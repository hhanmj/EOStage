import type { Bbox } from "./bridge";
import { wgs84ToGcj02 } from "./mapProviderGeometry.ts";

export type XyzExportFormat =
  | "gtiff"
  | "cog"
  | "mbtiles"
  | "pmtiles"
  | "zip"
  | "raw_folder"
  | "png"
  | "jpg"
  | "envi"
  | "vrt";

export type XyzCompression = "NONE" | "DEFLATE" | "LZW" | "JPEG" | "JPEG_75" | "WEBP";

export interface XyzZoomTileSummary {
  zoom: number;
  xMin: number;
  xMax: number;
  yMin: number;
  yMax: number;
  cols: number;
  rows: number;
  tileCount: number;
  widthPx: number;
  heightPx: number;
  networkDownloadBytes: number;
  uncompressedBytes: number;
  estimatedOutputBytes: number;
}

export interface XyzTileEstimate {
  bbox: Bbox;
  zooms: number[];
  perZoom: XyzZoomTileSummary[];
  totalTiles: number;
  rawRectTotalTiles: number;
  savedTilesByClip: number;
  savedPercentByClip: number;
  clippedByPolygon: boolean;
  maxWidthPx: number;
  maxHeightPx: number;
  maxGridWidthPx: number;
  maxGridHeightPx: number;
  totalNetworkDownloadBytes: number;
  totalUncompressedBytes: number;
  totalEstimatedOutputBytes: number;
  estimatedPeakMemoryBytes: number;
  needsCogStagingDisk: boolean;
  maxZoom: number;
  maxTilesLimit: number;
  exceedsSourceMaxZoom: boolean;
  exceedsHardLimit: boolean;
  exceedsSafeLimit: boolean;
  exceedsJpegDimensionLimit: boolean;
  suggestsGridSplit: boolean;
  overlayActive: boolean;
  overlayDatumMismatch: boolean;
}

const TILE_PX = 256;
const MIN_LAT = -85.0511;
const MAX_LAT = 85.0511;
const AVG_TILE_BYTES = 28 * 1024; // ~28 KB per compressed web tile (PNG/JPEG/WebP mix)
const AVG_OVERLAY_TILE_BYTES = 10 * 1024; // ~10 KB per transparent annotation PNG tile
const MAX_QUADTREE_VISITS = 80_000;

export const XYZ_OVERLAY_MAX_ZOOM: Record<string, number> = {
  tianditu_cia: 18,
  tianditu_cva: 18,
  gaode_labels: 18,
  esri_labels: 20,
  carto_labels: 20,
};

export function isGcj02OverlaySource(overlaySource?: string | null): boolean {
  return (overlaySource || "").trim().toLowerCase() === "gaode_labels";
}

export const XYZ_MAX_TILES_BIGTIFF = 500_000;
export const XYZ_MAX_TILES_MOSAIC = XYZ_MAX_TILES_BIGTIFF;
export const XYZ_MAX_TILES_PNG_JPG = 65_536;
export const XYZ_MAX_TILES_ARCHIVE = 200_000;
export const XYZ_MAX_TILES_SINGLE_ARCHIVE = 2_000_000;
export const XYZ_JPEG_MAX_DIMENSION = 65_535;
export const SAFE_TILE_LIMIT = XYZ_MAX_TILES_BIGTIFF;

export const XYZ_SOURCE_MAX_ZOOM: Record<string, number> = {
  nasa_blue_marble: 8,
  nasabluemarble: 8,
  blue_marble: 8,
  nasa_modis_terra_true_color: 9,
  nasa_modis_terra: 9,
  nasa_viirs_snpp_true_color: 9,
  nasa_viirs_snpp: 9,
  tianditu_terrain: 14,
  tiandituterrain: 14,
  tianditu_ter: 14,
  tianditu_terrain_label: 14,
  tianditu_terrain_labels: 14,
  tiandituterrainlabel: 14,
  tianditu_cta: 14,
  eox_sentinel2_2024: 14,
  eoxsentinel22024: 14,
  eox_sentinel2: 14,
  eoxsentinel2: 14,
  s2cloudless: 14,
  carto_light: 16,
  cartolight: 16,
  carto_dark: 16,
  cartodark: 16,
  opentopomap: 17,
  opentopo: 17,
  tianditu_satellite: 18,
  tianditusatellite: 18,
  tianditu_img: 18,
  tianditu_vector: 18,
  tiandituvector: 18,
  tianditu_vec: 18,
  tianditu_satellite_label: 18,
  tianditu_satellite_labels: 18,
  tianditusatellitelabel: 18,
  tianditu_image_label: 18,
  tianditu_cia: 18,
  tianditu_vector_label: 18,
  tianditu_vector_labels: 18,
  tiandituvectorlabel: 18,
  tianditu_cva: 18,
  gaode_satellite: 18,
  gaodesatellite: 18,
  gaode_sat: 18,
  gaode: 18,
  autonavi_satellite: 18,
  amap_satellite: 18,
  amap: 18,
  gaode_map: 18,
  gaodemap: 18,
  gaode_vector: 18,
  gaode_vec: 18,
  autonavi_vector: 18,
  amap_vector: 18,
  osm: 19,
  openstreetmap: 19,
  arcgis_topo: 19,
  arcgistopo: 19,
  esri_topo: 19,
  arcgis_hillshade: 16,
  arcgishillshade: 16,
  arcgis_hillshade_dark: 16,
  arcgishillshadedark: 16,
  arcgis_light_gray: 16,
  arcgislightgray: 16,
  arcgis_dark_gray: 16,
  arcgisdarkgray: 16,
  arcgis_ocean: 13,
  arcgisocean: 13,
  eox_black_marble: 8,
  eoxblackmarble: 8,
  arcgis_street: 19,
  arcgisstreet: 19,
  esri_street: 19,
  arcgis_satellite: 20,
  arcgissatellite: 20,
  esri_satellite: 20,
  esri: 20,
  esri_wayback: 20,
  google_satellite: 21,
  googlesatellite: 21,
  google_sat: 21,
  google: 21,
  google_hybrid: 21,
  googlehybrid: 21,
  google_map: 21,
  googlemap: 21,
  google_roadmap: 21,
  mt1: 21,
  custom: 22,
  custom_xyz: 22,
  custom_tms: 22,
};

const GCJ02_XYZ_SOURCES = new Set([
  "gaode_satellite",
  "gaodesatellite",
  "gaode_sat",
  "gaode",
  "autonavi_satellite",
  "amap_satellite",
  "amap",
  "gaode_map",
  "gaodemap",
  "gaode_vector",
  "gaode_vec",
  "autonavi_vector",
  "amap_vector",
]);

export function isGcj02XyzSource(
  source?: string | null,
  coordSys?: "auto" | "wgs84" | "gcj02" | null,
  customUrl?: string | null,
): boolean {
  if (coordSys === "gcj02") return true;
  if (coordSys === "wgs84") return false;
  const key = (source || "").trim().toLowerCase();
  if (GCJ02_XYZ_SOURCES.has(key)) {
    return true;
  }
  if (key === "custom" || key === "custom_xyz" || key === "custom_tms") {
    const urlLower = (customUrl || "").trim().toLowerCase();
    return (
      urlLower.includes("autonavi.com") ||
      urlLower.includes("amap.com") ||
      urlLower.includes("qq.com") ||
      urlLower.includes("gtimg.com")
    );
  }
  return false;
}

export function getXyzSourceMaxZoom(source?: string | null): number {
  const key = (source || "").trim().toLowerCase();
  if (/^wayback_\d{1,16}$/.test(key)) {
    return 20;
  }
  return XYZ_SOURCE_MAX_ZOOM[key] ?? 22;
}

export function getXyzMaxTilesLimit(
  exportFormat?: string | null,
  stitchMosaic = true,
  gridSplitMaxPx?: number | null,
): number {
  const fmt = (exportFormat || "gtiff").trim().toLowerCase();
  if (fmt === "pmtiles" || fmt === "mbtiles") {
    return XYZ_MAX_TILES_SINGLE_ARCHIVE;
  }
  if (fmt === "zip" || fmt === "raw_folder" || fmt === "raw") {
    return XYZ_MAX_TILES_ARCHIVE;
  }
  if (stitchMosaic && (fmt === "png" || fmt === "jpg" || fmt === "jpeg")) {
    return XYZ_MAX_TILES_PNG_JPG;
  }
  if (
    stitchMosaic &&
    (fmt === "gtiff" || fmt === "geotiff" || fmt === "tif" || fmt === "tiff") &&
    typeof gridSplitMaxPx === "number" &&
    Number.isFinite(gridSplitMaxPx) &&
    gridSplitMaxPx >= 1024
  ) {
    return XYZ_MAX_TILES_SINGLE_ARCHIVE;
  }
  const requiresRasterStitchOrVrt = stitchMosaic || fmt === "vrt";
  if (requiresRasterStitchOrVrt) {
    return XYZ_MAX_TILES_BIGTIFF;
  }
  return XYZ_MAX_TILES_ARCHIVE;
}

export function normalizeXyzZooms(
  zooms: readonly number[] | null | undefined,
  fallbackZoom: number | null = 15,
  maxZoomOrSource?: number | string | null,
): number[] {
  const ceiling =
    typeof maxZoomOrSource === "number"
      ? Math.min(22, Math.max(1, Math.round(maxZoomOrSource)))
      : typeof maxZoomOrSource === "string"
        ? getXyzSourceMaxZoom(maxZoomOrSource)
        : 22;
  const clean = new Set<number>();
  if (Array.isArray(zooms)) {
    for (const raw of zooms) {
      const z = Math.round(Number(raw));
      if (Number.isFinite(z) && z >= 1 && z <= ceiling) {
        clean.add(z);
      }
    }
  }
  if (clean.size === 0 && fallbackZoom !== null && Number.isFinite(fallbackZoom)) {
    const z = Math.min(ceiling, Math.max(1, Math.round(fallbackZoom)));
    clean.add(z);
  }
  return Array.from(clean).sort((a, b) => a - b);
}

export function lon2tile(lon: number, zoom: number): number {
  const n = Math.pow(2, zoom);
  const clampedLon = Math.min(179.9999, Math.max(-179.9999, lon));
  return Math.min(n - 1, Math.max(0, Math.floor(((clampedLon + 180) / 360) * n)));
}

export function lat2tile(lat: number, zoom: number): number {
  const n = Math.pow(2, zoom);
  const clampedLat = Math.min(MAX_LAT, Math.max(MIN_LAT, lat));
  const latRad = (clampedLat * Math.PI) / 180;
  const y = Math.floor(
    ((1 - Math.log(Math.tan(latRad) + 1 / Math.cos(latRad)) / Math.PI) / 2) * n,
  );
  return Math.min(n - 1, Math.max(0, y));
}

function tileXToLon(x: number, n: number): number {
  return (x / n) * 360 - 180;
}

function tileYToLat(y: number, n: number): number {
  return (Math.atan(Math.sinh(Math.PI * (1 - (2 * y) / n))) * 180) / Math.PI;
}

interface PolygonEdge {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
  minX: number;
  maxX: number;
  minY: number;
  maxY: number;
}

interface IndexedPolygon {
  outer: [number, number][];
  holes: [number, number][][];
  edges: PolygonEdge[];
  minX: number;
  maxX: number;
  minY: number;
  maxY: number;
}

function normalizeRing(
  raw: unknown,
  applyGcj02: boolean,
): [number, number][] | null | "antimeridian" {
  if (!Array.isArray(raw) || raw.length < 3) return null;
  const pts: [number, number][] = [];
  for (const item of raw) {
    if (
      !Array.isArray(item) ||
      item.length < 2 ||
      typeof item[0] !== "number" ||
      typeof item[1] !== "number" ||
      !Number.isFinite(item[0]) ||
      !Number.isFinite(item[1])
    ) {
      continue;
    }
    const [lon, lat] = applyGcj02 ? wgs84ToGcj02(item[0], item[1]) : [item[0], item[1]];
    pts.push([lon, lat]);
  }
  if (pts.length < 3) return null;
  const first = pts[0]!;
  const last = pts[pts.length - 1]!;
  if (first[0] !== last[0] || first[1] !== last[1]) {
    pts.push([first[0], first[1]]);
  }
  if (pts.length < 4) return null;
  for (let i = 0; i < pts.length - 1; i++) {
    if (Math.abs(pts[i + 1]![0] - pts[i]![0]) > 180) {
      return "antimeridian";
    }
  }
  return pts;
}

function buildIndexedPolygon(
  rawRings: unknown,
  applyGcj02: boolean,
): IndexedPolygon | null | "antimeridian" {
  if (!Array.isArray(rawRings) || rawRings.length === 0) return null;
  const outer = normalizeRing(rawRings[0], applyGcj02);
  if (outer === "antimeridian") return "antimeridian";
  if (!outer) return null;
  const holes: [number, number][][] = [];
  for (let i = 1; i < rawRings.length; i++) {
    const hole = normalizeRing(rawRings[i], applyGcj02);
    if (hole === "antimeridian") return "antimeridian";
    if (hole) holes.push(hole);
  }
  const edges: PolygonEdge[] = [];
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  const pushRingEdges = (ring: [number, number][], updateBounds: boolean) => {
    for (let i = 0; i < ring.length - 1; i++) {
      const [x0, y0] = ring[i]!;
      const [x1, y1] = ring[i + 1]!;
      const eMinX = Math.min(x0, x1);
      const eMaxX = Math.max(x0, x1);
      const eMinY = Math.min(y0, y1);
      const eMaxY = Math.max(y0, y1);
      edges.push({ x0, y0, x1, y1, minX: eMinX, maxX: eMaxX, minY: eMinY, maxY: eMaxY });
      if (updateBounds) {
        if (eMinX < minX) minX = eMinX;
        if (eMaxX > maxX) maxX = eMaxX;
        if (eMinY < minY) minY = eMinY;
        if (eMaxY > maxY) maxY = eMaxY;
      }
    }
  };
  pushRingEdges(outer, true);
  for (const h of holes) {
    pushRingEdges(h, false);
  }
  if (!Number.isFinite(minX) || edges.length === 0) return null;
  return { outer, holes, edges, minX, maxX, minY, maxY };
}

function extractIndexedPolygons(
  geom: Record<string, unknown> | null | undefined,
  applyGcj02: boolean,
): IndexedPolygon[] | null {
  if (!geom || typeof geom !== "object") return null;
  const out: IndexedPolygon[] = [];
  const visit = (node: unknown): boolean => {
    if (!node || typeof node !== "object") return true;
    const obj = node as Record<string, unknown>;
    const t = String(obj.type || "");
    if (t === "FeatureCollection" && Array.isArray(obj.features)) {
      for (const f of obj.features) {
        if (!visit(f)) return false;
      }
      return true;
    }
    if (t === "Feature") {
      return visit(obj.geometry);
    }
    if (t === "GeometryCollection" && Array.isArray(obj.geometries)) {
      for (const g of obj.geometries) {
        if (!visit(g)) return false;
      }
      return true;
    }
    if (t === "Polygon") {
      const poly = buildIndexedPolygon(obj.coordinates, applyGcj02);
      if (poly === "antimeridian") return false;
      if (poly) out.push(poly);
      return true;
    }
    if (t === "MultiPolygon" && Array.isArray(obj.coordinates)) {
      for (const polyCoords of obj.coordinates) {
        const poly = buildIndexedPolygon(polyCoords, applyGcj02);
        if (poly === "antimeridian") return false;
        if (poly) out.push(poly);
      }
      return true;
    }
    return true;
  };
  if (!visit(geom)) return null;
  return out.length > 0 ? out : null;
}

function pointInRing(px: number, py: number, ring: [number, number][]): boolean {
  let inside = false;
  for (let i = 0, j = ring.length - 1; i < ring.length; j = i++) {
    const xi = ring[i]![0];
    const yi = ring[i]![1];
    const xj = ring[j]![0];
    const yj = ring[j]![1];
    const intersects =
      yi > py !== yj > py && px < ((xj - xi) * (py - yi)) / (yj - yi) + xi;
    if (intersects) inside = !inside;
  }
  return inside;
}

function pointInIndexedPolygon(px: number, py: number, poly: IndexedPolygon): boolean {
  if (px < poly.minX || px > poly.maxX || py < poly.minY || py > poly.maxY) return false;
  if (!pointInRing(px, py, poly.outer)) return false;
  for (const hole of poly.holes) {
    if (pointInRing(px, py, hole)) return false;
  }
  return true;
}

function segmentIntersectsRect(
  e: PolygonEdge,
  w: number,
  s: number,
  east: number,
  n: number,
): boolean {
  if (e.maxX < w || e.minX > east || e.maxY < s || e.minY > n) return false;
  const dx = e.x1 - e.x0;
  const dy = e.y1 - e.y0;
  let t0 = 0;
  let t1 = 1;
  const clip = (p: number, q: number): boolean => {
    if (p === 0) return q >= 0;
    const r = q / p;
    if (p < 0) {
      if (r > t1) return false;
      if (r > t0) t0 = r;
    } else {
      if (r < t0) return false;
      if (r < t1) t1 = r;
    }
    return true;
  };
  return (
    clip(-dx, e.x0 - w) &&
    clip(dx, east - e.x0) &&
    clip(-dy, e.y0 - s) &&
    clip(dy, n - e.y0)
  );
}

export interface PolygonZoomTileCount {
  tileCount: number;
  xMin: number;
  xMax: number;
  yMin: number;
  yMax: number;
}

export function countPolygonTilesAtZoom(
  polygons: readonly IndexedPolygon[],
  zoom: number,
  xMin: number,
  xMax: number,
  yMin: number,
  yMax: number,
): PolygonZoomTileCount | null {
  if (polygons.length === 0 || xMin > xMax || yMin > yMax) return null;

  // Compute lowest common quadtree ancestor covering [xMin..xMax] x [yMin..yMax]
  const diffBits = (xMin ^ xMax) | (yMin ^ yMax);
  let ancestorShift = 0;
  let tmp = diffBits;
  while (tmp > 0) {
    ancestorShift += 1;
    tmp >>= 1;
  }
  const startZ = Math.max(0, zoom - ancestorShift);
  const startShift = zoom - startZ;
  const startX = xMin >> startShift;
  const startY = yMin >> startShift;

  let visits = 0;
  let aborted = false;
  let total = 0;
  let outMinX = Infinity;
  let outMaxX = -Infinity;
  let outMinY = Infinity;
  let outMaxY = -Infinity;

  type ActivePoly = { poly: IndexedPolygon; edges: PolygonEdge[] };
  const initialActive: ActivePoly[] = polygons.map((poly) => ({ poly, edges: poly.edges }));

  const recordRange = (cx0: number, cx1: number, cy0: number, cy1: number) => {
    total += (cx1 - cx0 + 1) * (cy1 - cy0 + 1);
    if (cx0 < outMinX) outMinX = cx0;
    if (cx1 > outMaxX) outMaxX = cx1;
    if (cy0 < outMinY) outMinY = cy0;
    if (cy1 > outMaxY) outMaxY = cy1;
  };

  const traverse = (nz: number, nx: number, ny: number, active: ActivePoly[]) => {
    if (aborted) return;
    visits += 1;
    if (visits > MAX_QUADTREE_VISITS) {
      aborted = true;
      return;
    }

    const shift = zoom - nz;
    const spanX0 = nx * Math.pow(2, shift);
    const spanX1 = (nx + 1) * Math.pow(2, shift) - 1;
    const spanY0 = ny * Math.pow(2, shift);
    const spanY1 = (ny + 1) * Math.pow(2, shift) - 1;
    const cx0 = Math.max(spanX0, xMin);
    const cx1 = Math.min(spanX1, xMax);
    const cy0 = Math.max(spanY0, yMin);
    const cy1 = Math.min(spanY1, yMax);
    if (cx0 > cx1 || cy0 > cy1) return;

    const nAtZ = Math.pow(2, nz);
    const nw = tileXToLon(nx, nAtZ);
    const ne = tileXToLon(nx + 1, nAtZ);
    const nn = tileYToLat(ny, nAtZ);
    const ns = tileYToLat(ny + 1, nAtZ);
    const midX = (nw + ne) * 0.5;
    const midY = (ns + nn) * 0.5;

    const nextActive: ActivePoly[] = [];
    for (const entry of active) {
      const { poly, edges } = entry;
      if (poly.maxX < nw || poly.minX > ne || poly.maxY < ns || poly.minY > nn) {
        continue;
      }
      const filtered: PolygonEdge[] = [];
      for (let i = 0; i < edges.length; i++) {
        const e = edges[i]!;
        if (segmentIntersectsRect(e, nw, ns, ne, nn)) {
          filtered.push(e);
        }
      }
      if (filtered.length === 0) {
        if (pointInIndexedPolygon(midX, midY, poly)) {
          recordRange(cx0, cx1, cy0, cy1);
          return;
        }
        continue;
      }
      nextActive.push({ poly, edges: filtered });
    }

    if (nextActive.length === 0) return;

    if (nz === zoom) {
      for (const entry of nextActive) {
        for (let i = 0; i < entry.edges.length; i++) {
          if (segmentIntersectsRect(entry.edges[i]!, nw, ns, ne, nn)) {
            recordRange(cx0, cx1, cy0, cy1);
            return;
          }
        }
        if (
          pointInIndexedPolygon(midX, midY, entry.poly) ||
          pointInIndexedPolygon(nw, ns, entry.poly) ||
          pointInIndexedPolygon(ne, ns, entry.poly) ||
          pointInIndexedPolygon(ne, nn, entry.poly) ||
          pointInIndexedPolygon(nw, nn, entry.poly)
        ) {
          recordRange(cx0, cx1, cy0, cy1);
          return;
        }
      }
      return;
    }

    const childZ = nz + 1;
    const bx = nx * 2;
    const by = ny * 2;
    traverse(childZ, bx, by, nextActive);
    traverse(childZ, bx + 1, by, nextActive);
    traverse(childZ, bx, by + 1, nextActive);
    traverse(childZ, bx + 1, by + 1, nextActive);
  };

  traverse(startZ, startX, startY, initialActive);
  if (aborted) return null;
  if (total === 0) {
    return { tileCount: 0, xMin, xMax, yMin, yMax };
  }
  return {
    tileCount: total,
    xMin: outMinX,
    xMax: outMaxX,
    yMin: outMinY,
    yMax: outMaxY,
  };
}

function outputCompressionRatio(format: string, compression: string): number {
  const fmt = format.toLowerCase();
  const comp = compression.toUpperCase();
  if (fmt === "vrt") return 0.0005;
  if (fmt === "mbtiles" || fmt === "pmtiles" || fmt === "zip" || fmt === "raw_folder" || fmt === "raw") {
    // Tile-archive formats store original compressed web tiles directly (+ small SQLite/PMTiles/ZIP index overhead)
    return 0;
  }
  if (fmt === "jpg" || fmt === "jpeg" || comp === "JPEG" || comp === "JPEG_75" || comp === "WEBP") return 0.18;
  if (fmt === "png") return 0.36;
  if (fmt === "envi") return 1.0;
  // GeoTIFF / COG (pure-Rust BigTIFF / GDAL on-disk ratios)
  if (comp === "NONE") return 1.0;
  if (comp === "DEFLATE") return 0.55;
  if (comp === "LZW") return 0.65;
  return 0.55;
}

export type EstimatorBboxInput =
  | Bbox
  | readonly [number, number, number, number];

function normalizeEstimatorBbox(
  bbox: EstimatorBboxInput | null | undefined,
): Bbox | null {
  if (!bbox) return null;
  let w: number;
  let s: number;
  let e: number;
  let n: number;
  if (Array.isArray(bbox)) {
    if (bbox.length !== 4) return null;
    [w, s, e, n] = bbox;
  } else {
    const obj = bbox as Bbox;
    w = obj.west;
    s = obj.south;
    e = obj.east;
    n = obj.north;
  }
  if (![w, s, e, n].every((v) => typeof v === "number" && Number.isFinite(v))) {
    return null;
  }
  return {
    west: Math.min(w, e),
    south: Math.min(s, n),
    east: Math.max(w, e),
    north: Math.max(s, n),
  };
}

function transformBboxWgs84ToGcj02(bbox: Bbox): Bbox {
  const corners: [number, number][] = [
    wgs84ToGcj02(bbox.west, bbox.south),
    wgs84ToGcj02(bbox.east, bbox.south),
    wgs84ToGcj02(bbox.east, bbox.north),
    wgs84ToGcj02(bbox.west, bbox.north),
  ];
  let west = Infinity;
  let east = -Infinity;
  let south = Infinity;
  let north = -Infinity;
  for (const [lon, lat] of corners) {
    if (lon < west) west = lon;
    if (lon > east) east = lon;
    if (lat < south) south = lat;
    if (lat > north) north = lat;
  }
  return { west, south, east, north };
}

export function estimateXyzTilesForBbox(
  bbox: EstimatorBboxInput | null | undefined,
  zoomsInput: readonly number[],
  options: {
    format?: string;
    exportFormat?: string;
    compression?: string;
    includeOverviews?: boolean;
    source?: string;
    stitchMosaic?: boolean;
    maxZoomOverride?: number | null;
    aoiGeometry?: Record<string, unknown> | null;
    clipToAoi?: boolean;
    coordSys?: "auto" | "wgs84" | "gcj02";
    overlaySource?: string | null;
    customUrl?: string | null;
    gridSplitMaxPx?: number | null;
  } = {},
): XyzTileEstimate | null {
  const normalizedBbox = normalizeEstimatorBbox(bbox);
  if (!normalizedBbox) {
    return null;
  }
  const baseIsGcj02 = isGcj02XyzSource(options.source, options.coordSys, options.customUrl);
  const applyGcj02 = Boolean(options.clipToAoi && options.aoiGeometry) && baseIsGcj02;
  const overlayKey = (options.overlaySource || "").trim().toLowerCase();
  const overlayActive =
    overlayKey !== "" &&
    overlayKey !== "none" &&
    Object.prototype.hasOwnProperty.call(XYZ_OVERLAY_MAX_ZOOM, overlayKey);
  const overlayMaxZoom = overlayActive ? (XYZ_OVERLAY_MAX_ZOOM[overlayKey] ?? 18) : 0;
  const overlayDatumMismatch = overlayActive && isGcj02OverlaySource(overlayKey) !== baseIsGcj02;
  const queryBbox = applyGcj02 ? transformBboxWgs84ToGcj02(normalizedBbox) : normalizedBbox;
  const { west, south, east, north } = queryBbox;
  const sourceMaxZoom = getXyzSourceMaxZoom(options.source);
  const maxZoom =
    typeof options.maxZoomOverride === "number" && Number.isFinite(options.maxZoomOverride)
      ? Math.min(sourceMaxZoom, Math.max(1, Math.round(options.maxZoomOverride)))
      : sourceMaxZoom;
  const rawValidZooms = Array.isArray(zoomsInput)
    ? zoomsInput.map((z) => Math.round(Number(z))).filter((z) => Number.isFinite(z))
    : [];
  const exceedsSourceMaxZoom = rawValidZooms.some((z) => z < 1 || z > maxZoom);
  const zooms = normalizeXyzZooms(zoomsInput, 15);
  const format = options.exportFormat ?? options.format ?? "gtiff";
  const fmt = format.toLowerCase();
  const stitchMosaic = options.stitchMosaic ?? true;
  const maxTilesLimit = getXyzMaxTilesLimit(format, stitchMosaic, options.gridSplitMaxPx);
  const compression = options.compression ?? "DEFLATE";
  const overviewMultiplier =
    options.includeOverviews && ["gtiff", "cog", "tif", "tiff"].includes(fmt)
      ? 1.33
      : 1.0;
  const ratio = outputCompressionRatio(format, compression);

  const indexedPolygons =
    options.clipToAoi && options.aoiGeometry
      ? extractIndexedPolygons(options.aoiGeometry, applyGcj02)
      : null;

  let rawRectTotalTiles = 0;
  let allZoomsPolygonClipped = Boolean(indexedPolygons && indexedPolygons.length > 0);

  const perZoom: XyzZoomTileSummary[] = zooms.map((zoom) => {
    const x0 = lon2tile(west, zoom);
    const x1 = lon2tile(east, zoom);
    const y0 = lat2tile(north, zoom);
    const y1 = lat2tile(south, zoom);
    const rectXMin = Math.min(x0, x1);
    const rectXMax = Math.max(x0, x1);
    const rectYMin = Math.min(y0, y1);
    const rectYMax = Math.max(y0, y1);
    const rectCols = rectXMax - rectXMin + 1;
    const rectRows = rectYMax - rectYMin + 1;
    const rectCount = rectCols * rectRows;
    rawRectTotalTiles += rectCount;

    let xMin = rectXMin;
    let xMax = rectXMax;
    let yMin = rectYMin;
    let yMax = rectYMax;
    let tileCount = rectCount;

    if (indexedPolygons && indexedPolygons.length > 0) {
      const polyCount = countPolygonTilesAtZoom(
        indexedPolygons,
        zoom,
        rectXMin,
        rectXMax,
        rectYMin,
        rectYMax,
      );
      if (polyCount && polyCount.tileCount > 0) {
        tileCount = polyCount.tileCount;
        xMin = polyCount.xMin;
        xMax = polyCount.xMax;
        yMin = polyCount.yMin;
        yMax = polyCount.yMax;
      } else {
        allZoomsPolygonClipped = false;
      }
    }

    const cols = xMax - xMin + 1;
    const rows = yMax - yMin + 1;
    const widthPx = cols * TILE_PX;
    const heightPx = rows * TILE_PX;
    const overlayExtraBytes = overlayActive && zoom <= overlayMaxZoom ? tileCount * AVG_OVERLAY_TILE_BYTES : 0;
    const networkDownloadBytes = tileCount * AVG_TILE_BYTES + overlayExtraBytes;
    // RGB 3 bytes/pixel uncompressed raster size
    const uncompressedBytes = widthPx * heightPx * 3;
    const estimatedOutputBytes =
      ratio === 0
        ? Math.round(networkDownloadBytes * 1.05)
        : Math.max(4096, Math.round(uncompressedBytes * ratio * overviewMultiplier));

    return {
      zoom,
      xMin,
      xMax,
      yMin,
      yMax,
      cols,
      rows,
      tileCount,
      widthPx,
      heightPx,
      networkDownloadBytes,
      uncompressedBytes,
      estimatedOutputBytes,
    };
  });

  let totalTiles = 0;
  let maxWidthPx = 0;
  let maxHeightPx = 0;
  let totalNetworkDownloadBytes = 0;
  let totalUncompressedBytes = 0;
  let totalEstimatedOutputBytes = 0;

  for (const item of perZoom) {
    totalTiles += item.tileCount;
    if (item.widthPx > maxWidthPx) maxWidthPx = item.widthPx;
    if (item.heightPx > maxHeightPx) maxHeightPx = item.heightPx;
    totalNetworkDownloadBytes += item.networkDownloadBytes;
    totalUncompressedBytes += item.uncompressedBytes;
    totalEstimatedOutputBytes += item.estimatedOutputBytes;
  }

  const clippedByPolygon = allZoomsPolygonClipped && totalTiles <= rawRectTotalTiles;
  const savedTilesByClip = clippedByPolygon ? Math.max(0, rawRectTotalTiles - totalTiles) : 0;
  const savedPercentByClip =
    clippedByPolygon && rawRectTotalTiles > 0
      ? Math.round((savedTilesByClip / rawRectTotalTiles) * 100)
      : 0;

  const needsCogStagingDisk = fmt === "cog";
  const estimatedPeakMemoryBytes =
    fmt === "vrt"
      ? 16 * 1024 * 1024
      : fmt === "mbtiles" || fmt === "pmtiles" || fmt === "zip"
        ? 24 * 1024 * 1024
        : Math.min(128 * 1024 * 1024, Math.max(32 * 1024 * 1024, maxWidthPx * 256 * 3 * 2));

  const requiresRasterStitch =
    stitchMosaic && fmt !== "mbtiles" && fmt !== "pmtiles" && fmt !== "vrt" && fmt !== "zip" && fmt !== "raw_folder";
  const exceedsHardLimit = totalTiles > maxTilesLimit;
  const suggestsGridSplit =
    stitchMosaic &&
    (fmt === "gtiff" || fmt === "geotiff" || fmt === "tif" || fmt === "tiff") &&
    totalTiles > XYZ_MAX_TILES_BIGTIFF &&
    !(typeof options.gridSplitMaxPx === "number" && options.gridSplitMaxPx >= 1024);
  const exceedsJpegDimensionLimit =
    requiresRasterStitch &&
    (fmt === "jpg" || fmt === "jpeg") &&
    (maxWidthPx > XYZ_JPEG_MAX_DIMENSION || maxHeightPx > XYZ_JPEG_MAX_DIMENSION);

  return {
    bbox: normalizedBbox,
    zooms,
    perZoom,
    totalTiles,
    rawRectTotalTiles,
    savedTilesByClip,
    savedPercentByClip,
    clippedByPolygon,
    maxWidthPx,
    maxHeightPx,
    maxGridWidthPx: maxWidthPx,
    maxGridHeightPx: maxHeightPx,
    totalNetworkDownloadBytes,
    totalUncompressedBytes,
    totalEstimatedOutputBytes,
    estimatedPeakMemoryBytes,
    needsCogStagingDisk,
    maxZoom,
    maxTilesLimit,
    exceedsSourceMaxZoom,
    exceedsHardLimit,
    exceedsSafeLimit: exceedsHardLimit,
    exceedsJpegDimensionLimit,
    suggestsGridSplit,
    overlayActive,
    overlayDatumMismatch,
  };
}

export interface XyzTileCoverageEnvelope {
  bbox: Bbox;
  zoom: number;
  xMin: number;
  xMax: number;
  yMin: number;
  yMax: number;
  cols: number;
  rows: number;
  tileCount: number;
}

const MERCATOR_MAX_LAT = 85.051129;

/**
 * Computes the union Web Mercator tile-grid bounding polygon envelope covering
 * `bbox` (and optional polygon `aoiGeometry` when `clipToAoi` is enabled) across
 * all normalized zoom levels, clamped to valid WGS84 coordinates.
 *
 * In Web Mercator slippy-tile grids, coarser zooms enclose finer zooms
 * (`Envelope(z_min) >= Envelope(z_max)`), so `zoom` records the coarsest
 * outermost zoom (`zooms[0]`) while `bbox` computes the explicit union across
 * every zoom in `zooms`. Returns `null` when the AOI or zoom selection is
 * empty/invalid.
 */
export function computeXyzTileCoverageBbox(
  bbox: EstimatorBboxInput | null | undefined,
  zoomsInput: readonly number[] | null | undefined,
  options: {
    source?: string | null;
    maxZoomOverride?: number | null;
    aoiGeometry?: Record<string, unknown> | null;
    clipToAoi?: boolean;
  } = {},
): XyzTileCoverageEnvelope | null {
  if (!bbox) return null;
  let rawWest: number;
  let rawSouth: number;
  let rawEast: number;
  let rawNorth: number;
  if (Array.isArray(bbox)) {
    if (bbox.length !== 4) return null;
    [rawWest, rawSouth, rawEast, rawNorth] = bbox;
  } else {
    const obj = bbox as Bbox;
    rawWest = obj.west;
    rawSouth = obj.south;
    rawEast = obj.east;
    rawNorth = obj.north;
  }
  if (
    ![rawWest, rawSouth, rawEast, rawNorth].every(
      (v) => typeof v === "number" && Number.isFinite(v),
    )
  ) {
    return null;
  }
  if (rawWest >= rawEast || rawSouth >= rawNorth) {
    return null;
  }
  const normalizedBbox: Bbox = {
    west: rawWest,
    south: rawSouth,
    east: rawEast,
    north: rawNorth,
  };
  const sourceMaxZoom = getXyzSourceMaxZoom(options.source);
  const effectiveMaxZoom =
    typeof options.maxZoomOverride === "number" && Number.isFinite(options.maxZoomOverride)
      ? Math.min(sourceMaxZoom, Math.max(1, Math.round(options.maxZoomOverride)))
      : sourceMaxZoom;
  const zooms = normalizeXyzZooms(zoomsInput, null, effectiveMaxZoom);
  if (zooms.length === 0) return null;

  const indexedPolygons =
    options.clipToAoi && options.aoiGeometry
      ? extractIndexedPolygons(options.aoiGeometry, false)
      : null;

  let unionWest = Infinity;
  let unionSouth = Infinity;
  let unionEast = -Infinity;
  let unionNorth = -Infinity;
  let coarsestMetrics: {
    zoom: number;
    xMin: number;
    xMax: number;
    yMin: number;
    yMax: number;
    cols: number;
    rows: number;
    tileCount: number;
  } | null = null;

  for (const zoom of zooms) {
    const x0 = lon2tile(normalizedBbox.west, zoom);
    const x1 = lon2tile(normalizedBbox.east, zoom);
    const y0 = lat2tile(normalizedBbox.north, zoom);
    const y1 = lat2tile(normalizedBbox.south, zoom);
    const rectXMin = Math.min(x0, x1);
    const rectXMax = Math.max(x0, x1);
    const rectYMin = Math.min(y0, y1);
    const rectYMax = Math.max(y0, y1);

    let xMin = rectXMin;
    let xMax = rectXMax;
    let yMin = rectYMin;
    let yMax = rectYMax;
    let tileCount = (rectXMax - rectXMin + 1) * (rectYMax - rectYMin + 1);

    if (indexedPolygons && indexedPolygons.length > 0) {
      const polyCount = countPolygonTilesAtZoom(
        indexedPolygons,
        zoom,
        rectXMin,
        rectXMax,
        rectYMin,
        rectYMax,
      );
      if (polyCount && polyCount.tileCount > 0) {
        xMin = polyCount.xMin;
        xMax = polyCount.xMax;
        yMin = polyCount.yMin;
        yMax = polyCount.yMax;
        tileCount = polyCount.tileCount;
      }
    }

    const n = Math.pow(2, zoom);
    const zWest = Math.max(-180, Math.min(180, tileXToLon(xMin, n)));
    const zEast = Math.max(-180, Math.min(180, tileXToLon(xMax + 1, n)));
    const zNorth = Math.max(-MERCATOR_MAX_LAT, Math.min(MERCATOR_MAX_LAT, tileYToLat(yMin, n)));
    const zSouth = Math.max(-MERCATOR_MAX_LAT, Math.min(MERCATOR_MAX_LAT, tileYToLat(yMax + 1, n)));
    if (zWest < zEast && zSouth < zNorth) {
      if (zWest < unionWest) unionWest = zWest;
      if (zSouth < unionSouth) unionSouth = zSouth;
      if (zEast > unionEast) unionEast = zEast;
      if (zNorth > unionNorth) unionNorth = zNorth;
    }
    if (!coarsestMetrics) {
      coarsestMetrics = {
        zoom,
        xMin,
        xMax,
        yMin,
        yMax,
        cols: xMax - xMin + 1,
        rows: yMax - yMin + 1,
        tileCount,
      };
    }
  }

  if (
    !coarsestMetrics ||
    !Number.isFinite(unionWest) ||
    !Number.isFinite(unionSouth) ||
    !Number.isFinite(unionEast) ||
    !Number.isFinite(unionNorth) ||
    unionWest >= unionEast ||
    unionSouth >= unionNorth
  ) {
    return null;
  }

  return {
    bbox: {
      west: unionWest,
      south: unionSouth,
      east: unionEast,
      north: unionNorth,
    },
    zoom: coarsestMetrics.zoom,
    xMin: coarsestMetrics.xMin,
    xMax: coarsestMetrics.xMax,
    yMin: coarsestMetrics.yMin,
    yMax: coarsestMetrics.yMax,
    cols: coarsestMetrics.cols,
    rows: coarsestMetrics.rows,
    tileCount: coarsestMetrics.tileCount,
  };
}

export function formatTileCount(count: number): string {
  return count.toLocaleString("en-US");
}

export function formatXyzByteSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 KB";
  const kb = bytes / 1024;
  if (kb < 1024) return `${Math.max(1, Math.round(kb))} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb >= 100 ? Math.round(mb) : mb.toFixed(1)} MB`;
  const gb = mb / 1024;
  return `${gb >= 10 ? gb.toFixed(1) : gb.toFixed(2)} GB`;
}

/** Condense sorted unique integer zoom levels into compact ranges (e.g. [10,11,12,14] -> "Z10–12, Z14"). */
export function formatCompactZoomRanges(zooms: readonly number[]): string {
  const unique = Array.from(
    new Set(zooms.filter((z) => Number.isInteger(z) && z >= 0)),
  ).sort((a, b) => a - b);
  if (unique.length === 0) return "";
  const ranges: string[] = [];
  let start = unique[0];
  let end = unique[0];
  for (let i = 1; i < unique.length; i += 1) {
    const z = unique[i];
    if (z === end + 1) {
      end = z;
    } else {
      ranges.push(start === end ? `Z${start}` : `Z${start}–${end}`);
      start = z;
      end = z;
    }
  }
  ranges.push(start === end ? `Z${start}` : `Z${start}–${end}`);
  return ranges.join(", ");
}
