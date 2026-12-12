export type GeeExportFormat = "gee_python" | "gee_javascript" | "csv" | "json";

export interface GeeAoiPolygonGeometry {
  type: "Polygon";
  coordinates: number[][][];
}

export interface GeeAoiMultiPolygonGeometry {
  type: "MultiPolygon";
  coordinates: number[][][][];
}

export type GeeExportAoiGeometry =
  | GeeAoiPolygonGeometry
  | GeeAoiMultiPolygonGeometry;

export interface GeeExportSceneItem {
  id: string;
  date?: string | null;
  cloudPct?: number | null;
  tile?: string | null;
  sensor?: string | null;
}

export interface GeeSelectionExportInput {
  datasetId: string;
  bbox: [number, number, number, number];
  aoiGeoJson?: GeeExportAoiGeometry | null;
  startDate: string;
  endDate: string;
  maxCloudPct?: number | null;
  cloudProperty?: string | null;
  selectedSceneIds?: string[];
  scenes?: GeeExportSceneItem[];
  bands?: string[];
  scaleMeters?: number | null;
  projectId?: string | null;
  exportedAtUtc?: string;
}

export interface GeeExportArtifact {
  format: GeeExportFormat;
  filename: string;
  mimeType: string;
  content: string;
  sceneCount: number;
}

const ISO_DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

function validateIsoDate(value: string, fieldName: string): string {
  const trimmed = value.trim();
  if (!ISO_DATE_RE.test(trimmed)) {
    throw new Error(`Invalid ${fieldName}: expected YYYY-MM-DD, got "${value}"`);
  }
  const [y, m, d] = trimmed.split("-").map(Number);
  const dt = new Date(Date.UTC(y, m - 1, d));
  if (
    dt.getUTCFullYear() !== y ||
    dt.getUTCMonth() !== m - 1 ||
    dt.getUTCDate() !== d
  ) {
    throw new Error(`Invalid calendar date for ${fieldName}: "${value}"`);
  }
  return trimmed;
}

/**
 * GEE `filterDate(start, end)` is half-open `[start, end)`.
 * EOStage uses inclusive `endDate`, so we advance `endDate` by 1 UTC day.
 */
export function computeExclusiveEndDate(inclusiveEndDate: string): string {
  const valid = validateIsoDate(inclusiveEndDate, "endDate");
  const [y, m, d] = valid.split("-").map(Number);
  const next = new Date(Date.UTC(y, m - 1, d + 1));
  const yy = String(next.getUTCFullYear()).padStart(4, "0");
  const mm = String(next.getUTCMonth() + 1).padStart(2, "0");
  const dd = String(next.getUTCDate()).padStart(2, "0");
  return `${yy}-${mm}-${dd}`;
}

function validateBbox(bbox: [number, number, number, number]): [number, number, number, number] {
  if (!Array.isArray(bbox) || bbox.length !== 4 || bbox.some((v) => !Number.isFinite(v))) {
    throw new Error("Invalid bbox: expected 4 finite numbers [west, south, east, north]");
  }
  const [west, south, east, north] = bbox;
  if (west < -180 || east > 180 || south < -90 || north > 90 || west >= east || south >= north) {
    throw new Error(
      `Invalid bbox bounds: [${west}, ${south}, ${east}, ${north}]`
    );
  }
  return [west, south, east, north];
}

function normalizeUniqueStrings(values: string[] | undefined): string[] {
  if (!values || values.length === 0) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of values) {
    const trimmed = String(raw ?? "").trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}

function normalizeScenes(input: GeeSelectionExportInput): GeeExportSceneItem[] {
  const map = new Map<string, GeeExportSceneItem>();
  for (const item of input.scenes ?? []) {
    const id = String(item?.id ?? "").trim();
    if (!id || map.has(id)) continue;
    map.set(id, {
      id,
      date: item.date ?? null,
      cloudPct:
        typeof item.cloudPct === "number" && Number.isFinite(item.cloudPct)
          ? item.cloudPct
          : null,
      tile: item.tile ?? null,
      sensor: item.sensor ?? null,
    });
  }
  for (const id of normalizeUniqueStrings(input.selectedSceneIds)) {
    if (!map.has(id)) {
      map.set(id, { id, date: null, cloudPct: null, tile: null, sensor: null });
    }
  }
  return Array.from(map.values());
}

function slugifyDatasetId(datasetId: string): string {
  const cleaned = datasetId
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned || "gee-dataset";
}

function escapeCsvCell(value: string | number | null | undefined): string {
  if (value === null || value === undefined) return "";
  const str = String(value);
  if (/[",\r\n]/.test(str)) {
    return `"${str.replace(/"/g, '""')}"`;
  }
  return str;
}

function formatPyGeometry(
  bbox: [number, number, number, number],
  aoiGeoJson: GeeExportAoiGeometry | null | undefined
): string {
  if (aoiGeoJson?.type === "Polygon") {
    return `ee.Geometry.Polygon(${JSON.stringify(aoiGeoJson.coordinates)})`;
  }
  if (aoiGeoJson?.type === "MultiPolygon") {
    return `ee.Geometry.MultiPolygon(${JSON.stringify(aoiGeoJson.coordinates)})`;
  }
  return `ee.Geometry.Rectangle(${JSON.stringify(bbox)})`;
}

function formatJsGeometry(
  bbox: [number, number, number, number],
  aoiGeoJson: GeeExportAoiGeometry | null | undefined
): string {
  if (aoiGeoJson?.type === "Polygon") {
    return `ee.Geometry.Polygon(${JSON.stringify(aoiGeoJson.coordinates)})`;
  }
  if (aoiGeoJson?.type === "MultiPolygon") {
    return `ee.Geometry.MultiPolygon(${JSON.stringify(aoiGeoJson.coordinates)})`;
  }
  return `ee.Geometry.Rectangle(${JSON.stringify(bbox)})`;
}

function buildPythonCode(
  input: GeeSelectionExportInput,
  bbox: [number, number, number, number],
  startDate: string,
  endDate: string,
  exclusiveEndDate: string,
  sceneIds: string[],
  bands: string[],
  exportedAtUtc: string
): string {
  const projectId = input.projectId?.trim() || "";
  const initLine = projectId
    ? `ee.Initialize(project=${JSON.stringify(projectId)})`
    : "ee.Initialize()";

  const lines: string[] = [
    "# Generated by EOStage GEE Selection Export",
    `# Exported at (UTC): ${exportedAtUtc}`,
    `# Dataset: ${input.datasetId.trim()}`,
    `# Date range (inclusive): ${startDate} .. ${endDate} (GEE exclusive end: ${exclusiveEndDate})`,
    "import ee",
    "",
    initLine,
    "",
    `aoi = ${formatPyGeometry(bbox, input.aoiGeoJson)}`,
    `dataset_id = ${JSON.stringify(input.datasetId.trim())}`,
    "",
    "collection = (",
    "    ee.ImageCollection(dataset_id)",
    "    .filterBounds(aoi)",
    `    .filterDate(${JSON.stringify(startDate)}, ${JSON.stringify(exclusiveEndDate)})`,
  ];

  if (
    typeof input.maxCloudPct === "number" &&
    Number.isFinite(input.maxCloudPct) &&
    input.cloudProperty?.trim()
  ) {
    lines.push(
      `    .filter(ee.Filter.lte(${JSON.stringify(input.cloudProperty.trim())}, ${input.maxCloudPct}))`
    );
  }

  if (sceneIds.length > 0) {
    lines.push(`    .filter(ee.Filter.inList("system:index", ${JSON.stringify(sceneIds)}))`);
  }

  if (bands.length > 0) {
    lines.push(`    .select(${JSON.stringify(bands)})`);
  }

  lines.push(")", "");
  lines.push('print("Matched scenes:", collection.size().getInfo())');
  if (typeof input.scaleMeters === "number" && Number.isFinite(input.scaleMeters)) {
    lines.push(`target_scale_m = ${input.scaleMeters}`);
  }
  lines.push("composite = collection.median().clip(aoi)");
  return `${lines.join("\n")}\n`;
}

function buildJavaScriptCode(
  input: GeeSelectionExportInput,
  bbox: [number, number, number, number],
  startDate: string,
  endDate: string,
  exclusiveEndDate: string,
  sceneIds: string[],
  bands: string[],
  exportedAtUtc: string
): string {
  const lines: string[] = [
    "// Generated by EOStage GEE Selection Export",
    `// Exported at (UTC): ${exportedAtUtc}`,
    `// Dataset: ${input.datasetId.trim()}`,
    `// Date range (inclusive): ${startDate} .. ${endDate} (GEE exclusive end: ${exclusiveEndDate})`,
    `var aoi = ${formatJsGeometry(bbox, input.aoiGeoJson)};`,
    `var datasetId = ${JSON.stringify(input.datasetId.trim())};`,
    "",
    "var collection = ee.ImageCollection(datasetId)",
    "  .filterBounds(aoi)",
    `  .filterDate(${JSON.stringify(startDate)}, ${JSON.stringify(exclusiveEndDate)})`,
  ];

  if (
    typeof input.maxCloudPct === "number" &&
    Number.isFinite(input.maxCloudPct) &&
    input.cloudProperty?.trim()
  ) {
    lines.push(
      `  .filter(ee.Filter.lte(${JSON.stringify(input.cloudProperty.trim())}, ${input.maxCloudPct}))`
    );
  }

  if (sceneIds.length > 0) {
    lines.push(`  .filter(ee.Filter.inList("system:index", ${JSON.stringify(sceneIds)}))`);
  }

  if (bands.length > 0) {
    lines.push(`  .select(${JSON.stringify(bands)})`);
  }

  lines[lines.length - 1] = `${lines[lines.length - 1]};`;
  lines.push("");
  lines.push('print("Matched scenes:", collection.size());');
  lines.push("Map.centerObject(aoi, 10);");
  lines.push('Map.addLayer(collection.median().clip(aoi), {}, "EOStage Selection Median");');
  return `${lines.join("\n")}\n`;
}

function buildCsvContent(
  input: GeeSelectionExportInput,
  bbox: [number, number, number, number],
  startDate: string,
  endDate: string,
  exclusiveEndDate: string,
  scenes: GeeExportSceneItem[],
  exportedAtUtc: string
): string {
  const headerLines = [
    `# dataset_id=${input.datasetId.trim()}`,
    `# bbox=${bbox.join(",")}`,
    `# start_date=${startDate}`,
    `# end_date=${endDate}`,
    `# exclusive_end_date=${exclusiveEndDate}`,
    `# max_cloud_pct=${typeof input.maxCloudPct === "number" ? input.maxCloudPct : ""}`,
    `# cloud_property=${input.cloudProperty?.trim() ?? ""}`,
    `# exported_at_utc=${exportedAtUtc}`,
    "system_index,date,cloud_pct,tile,sensor",
  ];

  const rows = scenes.map((s) =>
    [
      escapeCsvCell(s.id),
      escapeCsvCell(s.date ?? ""),
      escapeCsvCell(s.cloudPct ?? ""),
      escapeCsvCell(s.tile ?? ""),
      escapeCsvCell(s.sensor ?? ""),
    ].join(",")
  );

  return `${[...headerLines, ...rows].join("\n")}\n`;
}

function buildJsonContent(
  input: GeeSelectionExportInput,
  bbox: [number, number, number, number],
  startDate: string,
  endDate: string,
  exclusiveEndDate: string,
  scenes: GeeExportSceneItem[],
  bands: string[],
  exportedAtUtc: string
): string {
  const payload = {
    schema_version: "1.0",
    exported_at_utc: exportedAtUtc,
    dataset_id: input.datasetId.trim(),
    project_id: input.projectId?.trim() || null,
    bbox,
    aoi_geojson: input.aoiGeoJson ?? null,
    start_date: startDate,
    end_date: endDate,
    exclusive_end_date: exclusiveEndDate,
    max_cloud_pct:
      typeof input.maxCloudPct === "number" && Number.isFinite(input.maxCloudPct)
        ? input.maxCloudPct
        : null,
    cloud_property: input.cloudProperty?.trim() || null,
    bands,
    scale_meters:
      typeof input.scaleMeters === "number" && Number.isFinite(input.scaleMeters)
        ? input.scaleMeters
        : null,
    selected_scene_count: scenes.length,
    scenes: scenes.map((s) => ({
      system_index: s.id,
      date: s.date ?? null,
      cloud_pct: s.cloudPct ?? null,
      tile: s.tile ?? null,
      sensor: s.sensor ?? null,
    })),
  };
  return `${JSON.stringify(payload, null, 2)}\n`;
}

export function buildGeeSelectionExport(
  input: GeeSelectionExportInput,
  format: GeeExportFormat
): GeeExportArtifact {
  const datasetId = String(input.datasetId ?? "").trim();
  if (!datasetId) {
    throw new Error("datasetId is required");
  }
  const bbox = validateBbox(input.bbox);
  const startDate = validateIsoDate(input.startDate, "startDate");
  const endDate = validateIsoDate(input.endDate, "endDate");
  if (startDate > endDate) {
    throw new Error(`startDate (${startDate}) cannot be after endDate (${endDate})`);
  }
  const exclusiveEndDate = computeExclusiveEndDate(endDate);
  const exportedAtUtc = input.exportedAtUtc?.trim() || new Date().toISOString();
  const scenes = normalizeScenes(input);
  const sceneIds = scenes.map((s) => s.id);
  const bands = normalizeUniqueStrings(input.bands);
  const slug = slugifyDatasetId(datasetId);
  const dateStamp = `${startDate}_${endDate}`;

  switch (format) {
    case "gee_python":
      return {
        format,
        filename: `eostage-${slug}-${dateStamp}.py`,
        mimeType: "text/x-python;charset=utf-8",
        content: buildPythonCode(
          input,
          bbox,
          startDate,
          endDate,
          exclusiveEndDate,
          sceneIds,
          bands,
          exportedAtUtc
        ),
        sceneCount: scenes.length,
      };
    case "gee_javascript":
      return {
        format,
        filename: `eostage-${slug}-${dateStamp}.js`,
        mimeType: "application/javascript;charset=utf-8",
        content: buildJavaScriptCode(
          input,
          bbox,
          startDate,
          endDate,
          exclusiveEndDate,
          sceneIds,
          bands,
          exportedAtUtc
        ),
        sceneCount: scenes.length,
      };
    case "csv":
      return {
        format,
        filename: `eostage-${slug}-${dateStamp}.csv`,
        mimeType: "text/csv;charset=utf-8",
        content: buildCsvContent(
          input,
          bbox,
          startDate,
          endDate,
          exclusiveEndDate,
          scenes,
          exportedAtUtc
        ),
        sceneCount: scenes.length,
      };
    case "json":
      return {
        format,
        filename: `eostage-${slug}-${dateStamp}.json`,
        mimeType: "application/json;charset=utf-8",
        content: buildJsonContent(
          input,
          bbox,
          startDate,
          endDate,
          exclusiveEndDate,
          scenes,
          bands,
          exportedAtUtc
        ),
        sceneCount: scenes.length,
      };
  }
}
