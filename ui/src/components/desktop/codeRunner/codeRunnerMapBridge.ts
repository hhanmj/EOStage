import {
  buildCodeRunnerLayerId,
  redactCodeRunnerDiagnosticText,
  type CodeRunnerArtifactUpdatedEvent,
  type CodeRunnerFixContext,
  type ExecutableScriptArtifact,
} from "../../../shell/api/codeRunnerTypes.ts";
import { inspectLocalGisFile } from "../../../lib/localGisDrop.ts";
import { unifiedMapLayerStore } from "../../../lib/mapLayers/unifiedMapLayerStore.ts";
import type {
  BboxTuple,
  LayerOrigin,
  LayerProvenance,
  LayerRenderPayload,
  MapWorkspaceId,
  UnifiedMapLayerInput,
} from "../../../lib/mapLayers/unifiedTypes.ts";

export interface CodeRunnerMapUpsertResult {
  count: number;
  layerIds: string[];
  bounds: BboxTuple | null;
}

export interface UpsertCodeRunnerArtifactsOptions {
  autoZoom?: boolean;
  workspaceRootDir?: string | null;
  inspectLocalFile?: typeof inspectLocalGisFile;
}

function isValidWgs84Bbox(raw: unknown): raw is BboxTuple {
  return (
    Array.isArray(raw) &&
    raw.length === 4 &&
    raw.every((v) => typeof v === "number" && Number.isFinite(v)) &&
    raw[0] < raw[2] &&
    raw[1] < raw[3] &&
    raw[0] >= -180 &&
    raw[2] <= 180 &&
    raw[1] >= -90 &&
    raw[3] <= 90
  );
}

function mergeBbox(a: BboxTuple | null, b: BboxTuple | null): BboxTuple | null {
  if (!a) return b;
  if (!b) return a;
  return [
    Math.min(a[0], b[0]),
    Math.min(a[1], b[1]),
    Math.max(a[2], b[2]),
    Math.max(a[3], b[3]),
  ];
}

function extractBbox(raw: unknown, artifact: ExecutableScriptArtifact): BboxTuple | null {
  if (isValidWgs84Bbox(raw)) return [raw[0], raw[1], raw[2], raw[3]];
  if (artifact.target.kind === "cloud_gee" && isValidWgs84Bbox(artifact.target.bbox)) {
    return [...artifact.target.bbox];
  }
  const param = artifact.parameters.find((p) => p.value_type === "bbox" && isValidWgs84Bbox(p.value));
  return param && isValidWgs84Bbox(param.value) ? [...param.value] : null;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
}

function isNonEmptyGeoJson(raw: unknown): raw is Record<string, unknown> {
  const rec = asRecord(raw);
  if (!rec || typeof rec.type !== "string") return false;
  if (rec.type === "FeatureCollection") {
    return Array.isArray(rec.features) && rec.features.length > 0;
  }
  if (rec.type === "Feature") {
    return Boolean(asRecord(rec.geometry));
  }
  if (rec.type === "GeometryCollection") {
    return Array.isArray(rec.geometries) && rec.geometries.length > 0;
  }
  return Array.isArray(rec.coordinates);
}

function isAbsoluteFilePath(filePath: string): boolean {
  return (
    filePath.startsWith("/") ||
    filePath.startsWith("\\\\") ||
    /^[a-zA-Z]:[\\/]/.test(filePath)
  );
}

/**
 * Matches backend `load_ws` workspace root resolution:
 * - When `root_dir` is non-empty, use it directly.
 * - Otherwise (default/migrated workspaces where `root_dir === null`), use the
 *   parent directory of `scratch_root` (`<ws_root>/scratch` -> `<ws_root>`).
 */
export function resolveWorkspaceRootDir(
  rootDir?: string | null,
  scratchRoot?: string | null,
): string | null {
  const explicit = typeof rootDir === "string" ? rootDir.trim() : "";
  if (explicit) return explicit;
  const scratch = typeof scratchRoot === "string" ? scratchRoot.trim() : "";
  if (!scratch) return null;
  const trimmed = scratch.replace(/[\\/]+$/, "");
  if (!trimmed) return scratch;
  const parent = trimmed.replace(/[\\/][^\\/]+$/, "");
  return parent || trimmed;
}

/**
 * Resolves the originating workspace root directory for a `code_runner:artifact_updated`
 * event without leaking the currently active workspace's root into another workspace's
 * artifact when the user switches workspaces mid-run.
 */
export function resolveWorkspaceRootForCodeRunnerEvent(params: {
  eventWorkspaceId: string;
  activeWorkspaceId: string | null;
  activeWorkspaceRootDir: string | null;
  workspaceRootById: ReadonlyMap<string, string | null>;
  registeredWorkspaceRootDir?: string | null;
}): string | null {
  const {
    eventWorkspaceId,
    activeWorkspaceId,
    activeWorkspaceRootDir,
    workspaceRootById,
    registeredWorkspaceRootDir,
  } = params;
  if (registeredWorkspaceRootDir) return registeredWorkspaceRootDir;
  if (workspaceRootById.has(eventWorkspaceId)) {
    return workspaceRootById.get(eventWorkspaceId) ?? null;
  }
  if (activeWorkspaceId && eventWorkspaceId === activeWorkspaceId) {
    return activeWorkspaceRootDir ?? null;
  }
  return null;
}

function resolveSpatialFilePath(relPath: string, workspaceRootDir?: string | null): string {
  const trimmed = relPath.trim();
  if (!trimmed || isAbsoluteFilePath(trimmed)) return trimmed;
  const root = typeof workspaceRootDir === "string" ? workspaceRootDir.trim() : "";
  if (!root) return trimmed;
  const cleanRoot = root.replace(/[\\/]+$/, "");
  const cleanRel = trimmed.replace(/^[\\/]+/, "");
  const sep = cleanRoot.includes("\\") && !cleanRoot.includes("/") ? "\\" : "/";
  return `${cleanRoot}${sep}${cleanRel}`;
}

function isGenuineSpatialOutputFile(file: { rel_path?: string; kind?: string }): boolean {
  const rel = (file.rel_path ?? "").trim().toLowerCase();
  const kind = (file.kind ?? "").trim().toLowerCase();
  if (!rel) return false;
  // Never mount arbitrary non-georeferenced chart PNGs/JPEGs as map overlays
  if (/\.(png|jpe?g|svg|webp|pdf|csv|txt|md|html?)$/i.test(rel)) return false;
  if (/\.(tiff?|geojson)$/i.test(rel)) return true;
  if (rel.endsWith(".json") && (kind === "geojson" || kind === "vector")) return true;
  return kind === "geotiff" || kind === "geojson";
}

function buildSourceLayerInput(
  origin: "geo_compute" | "gee_cloud",
  id: string,
  title: string,
  payload: LayerRenderPayload,
  bbox: BboxTuple | null,
  provenance: Partial<LayerProvenance>,
  rec: Record<string, unknown>,
  defaultOp: string,
): UnifiedMapLayerInput {
  return {
    id,
    origin,
    renderKind: payload.renderKind,
    title,
    subtitle: typeof rec.operation === "string" ? rec.operation : defaultOp,
    ...(bbox ? { bbox } : {}),
    pinned: false,
    removable: true,
    reorderable: true,
    style: {
      visible: true,
      opacity: payload.renderKind === "geojson_vector" ? 0.95 : 0.9,
      blendMode: "normal",
    },
    provenance: {
      ...provenance,
      operation: typeof rec.operation === "string" ? rec.operation : defaultOp,
      ...(origin === "gee_cloud"
        ? { datasetId: typeof rec.dataset_id === "string" ? rec.dataset_id : "gee_script" }
        : {}),
    },
    payload,
    metadata: {
      stats: asRecord(rec.stats),
      unit: typeof rec.unit === "string" ? rec.unit : "",
    },
  };
}

function resolveLayerInput(
  artifact: ExecutableScriptArtifact,
  event: CodeRunnerArtifactUpdatedEvent,
  rec: Record<string, unknown>,
  index: number,
): UnifiedMapLayerInput | null {
  const origin: "geo_compute" | "gee_cloud" =
    event.source_kind === "gee_cloud" ? "gee_cloud" : "geo_compute";
  const layerKey =
    (typeof rec.layer_key === "string" && rec.layer_key.trim()) ||
    (typeof rec.id === "string" && rec.id.trim()) ||
    (typeof rec.kind === "string" && rec.kind.trim() ? `${rec.kind.trim()}_${index}` : `layer_${index}`);
  const id = buildCodeRunnerLayerId(origin, artifact.script_id, layerKey);
  const title = (typeof rec.title === "string" && rec.title.trim()) || artifact.title || artifact.script_rel_path;
  const bbox = extractBbox(rec.bbox ?? rec.bounds, artifact);
  const provenance: Partial<LayerProvenance> = {
    agentSessionId: artifact.session_id ?? undefined,
    agentRunId: event.run_id,
    mcpToolName: "code_runner_execute",
    artifactId: event.lineage_entry_id ?? artifact.script_id,
    filePath: typeof rec.output_path === "string" ? rec.output_path : artifact.script_rel_path,
    operation: typeof rec.operation === "string" ? rec.operation : "script_run",
  };

  if (typeof rec.tile_url_template === "string" && rec.tile_url_template.trim()) {
    return buildSourceLayerInput(
      origin, id, title,
      {
        renderKind: "xyz_tile",
        tileUrlTemplate: rec.tile_url_template.trim(),
        previewDataUrl: typeof rec.preview_data_url === "string" ? rec.preview_data_url : undefined,
        ...(bbox ? { bounds: bbox } : {}),
      },
      bbox, provenance, rec, origin === "gee_cloud" ? "gee_script_run" : "python_script_run",
    );
  }
  const geojson = rec.geojson ?? rec.data;
  if (isNonEmptyGeoJson(geojson)) {
    return buildSourceLayerInput(
      origin, id, title,
      { renderKind: "geojson_vector", data: geojson },
      bbox, provenance, rec, origin === "gee_cloud" ? "gee_script_vector" : "python_script_vector",
    );
  }
  const imageUrl =
    (typeof rec.image_url === "string" && rec.image_url.trim()) ||
    (typeof rec.preview_data_url === "string" && rec.preview_data_url.trim()) || "";
  if (imageUrl && bbox) {
    return buildSourceLayerInput(
      origin, id, title,
      { renderKind: "cog_image", imageUrl, bounds: bbox },
      bbox, provenance, rec, origin === "gee_cloud" ? "gee_script_raster" : "python_script_raster",
    );
  }
  return null;
}

/**
 * Upserts renderable Code Runner spatial outputs into `unifiedMapLayerStore`
 * with their true `LayerOrigin` (`geo_compute` or `gee_cloud`) and preserved style.
 */
export async function upsertCodeRunnerArtifactsToMapLayerRegistry(
  workspaceId: MapWorkspaceId,
  artifact: ExecutableScriptArtifact,
  event: CodeRunnerArtifactUpdatedEvent,
  options?: UpsertCodeRunnerArtifactsOptions,
): Promise<CodeRunnerMapUpsertResult> {
  const sourceOrigin: LayerOrigin =
    event.source_kind === "gee_cloud" ? "gee_cloud" : "geo_compute";
  const records = Array.isArray(event.layer_records) ? event.layer_records : [];
  const layerIds: string[] = [];
  let unionBounds: BboxTuple | null = null;

  for (let i = 0; i < records.length; i += 1) {
    const rec = asRecord(records[i]);
    const input = rec ? resolveLayerInput(artifact, event, rec, i) : null;
    if (!input) continue;
    unifiedMapLayerStore.upsertLayer(workspaceId, input, {
      autoZoom: options?.autoZoom ?? false,
      placeOnTop: true,
      preserveExistingStyle: true,
    });
    layerIds.push(input.id);
    unionBounds = mergeBbox(unionBounds, input.bbox ?? null);
  }

  if (layerIds.length === 0 && sourceOrigin === "geo_compute" && Array.isArray(event.files)) {
    const spatialFiles = event.files.filter(isGenuineSpatialOutputFile);
    const inspectFile = options?.inspectLocalFile ?? inspectLocalGisFile;

    for (const spatialFile of spatialFiles) {
      const absPath = resolveSpatialFilePath(spatialFile.rel_path, options?.workspaceRootDir);
      if (!absPath) continue;
      let inspected: Awaited<ReturnType<typeof inspectLocalGisFile>>;
      try {
        inspected = await inspectFile(absPath, { renderPreview: true });
      } catch {
        continue;
      }
      if (!inspected || !inspected.ok) continue;

      const bbox = isValidWgs84Bbox(inspected.wgs84_bbox)
        ? inspected.wgs84_bbox
        : extractBbox(null, artifact);
      const id = buildCodeRunnerLayerId("geo_compute", artifact.script_id, spatialFile.rel_path);
      const baseTitle =
        spatialFiles.length > 1
          ? inspected.file_name || spatialFile.rel_path.split(/[\\/]/).pop() || spatialFile.rel_path
          : artifact.title || inspected.file_name || spatialFile.rel_path;

      const provenance: Partial<LayerProvenance> = {
        agentSessionId: artifact.session_id ?? undefined,
        agentRunId: event.run_id,
        mcpToolName: "code_runner_execute",
        artifactId: event.lineage_entry_id ?? artifact.script_id,
        filePath: absPath,
        operation: inspected.kind === "vector" ? "python_script_vector" : "python_script_raster",
      };

      if (inspected.kind === "vector") {
        if (!isNonEmptyGeoJson(inspected.vector_geojson)) continue;
        unifiedMapLayerStore.upsertLayer(
          workspaceId,
          {
            id,
            origin: "geo_compute",
            renderKind: "geojson_vector",
            title: baseTitle,
            subtitle: "python_script_vector",
            ...(bbox ? { bbox } : {}),
            pinned: false,
            removable: true,
            reorderable: true,
            style: { visible: true, opacity: 0.95, blendMode: "normal" },
            provenance,
            payload: {
              renderKind: "geojson_vector",
              data: inspected.vector_geojson as Record<string, unknown>,
            },
          },
          { autoZoom: options?.autoZoom ?? false, placeOnTop: true, preserveExistingStyle: true },
        );
        layerIds.push(id);
        unionBounds = mergeBbox(unionBounds, bbox);
      } else if (inspected.kind === "raster") {
        if (
          !inspected.can_map_preview ||
          typeof inspected.preview_data_url !== "string" ||
          !inspected.preview_data_url.trim() ||
          !isValidWgs84Bbox(inspected.wgs84_bbox)
        ) {
          continue;
        }
        unifiedMapLayerStore.upsertLayer(
          workspaceId,
          {
            id,
            origin: "geo_compute",
            renderKind: "cog_image",
            title: baseTitle,
            subtitle: "python_script_raster",
            bbox: inspected.wgs84_bbox,
            pinned: false,
            removable: true,
            reorderable: true,
            style: { visible: true, opacity: 0.9, blendMode: "normal" },
            provenance,
            payload: {
              renderKind: "cog_image",
              imageUrl: inspected.preview_data_url.trim(),
              bounds: inspected.wgs84_bbox,
            },
          },
          { autoZoom: options?.autoZoom ?? false, placeOnTop: true, preserveExistingStyle: true },
        );
        layerIds.push(id);
        unionBounds = mergeBbox(unionBounds, inspected.wgs84_bbox);
      }
    }
  }

  return {
    count: layerIds.length,
    layerIds,
    bounds: unionBounds,
  };
}

/** Formats a bounded, secret-redacted troubleshooting prompt for the Agent. */
export function formatCodeRunnerFixPrompt(ctx: CodeRunnerFixContext): string {
  const lines: string[] = [
    `Please diagnose and fix the script execution error in \`${ctx.scriptRelPath}\` (v${ctx.version}, target: ${ctx.targetSummary}).`,
  ];
  if (typeof ctx.errorLine === "number" && ctx.errorLine > 0) lines.push(`Error line: L${ctx.errorLine}`);
  if (ctx.errorSummary.trim()) lines.push(`Error summary: ${redactCodeRunnerDiagnosticText(ctx.errorSummary.trim())}`);
  if (ctx.stderrExcerpt.trim()) {
    lines.push("Stderr excerpt:", "```", redactCodeRunnerDiagnosticText(ctx.stderrExcerpt.trim()).slice(-2400), "```");
  }
  if (ctx.codeSnippetAroundError.trim()) {
    lines.push("Code around error:", "```", redactCodeRunnerDiagnosticText(ctx.codeSnippetAroundError.trim()).slice(0, 1600), "```");
  }
  if (ctx.unifiedDiff.trim()) {
    lines.push("Diff since last working revision:", "```diff", redactCodeRunnerDiagnosticText(ctx.unifiedDiff.trim()).slice(0, 2400), "```");
  }
  return lines.join("\n").slice(0, 8000);
}
