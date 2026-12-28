import {
  buildCodeRunnerLayerId,
  redactCodeRunnerDiagnosticText,
  type CodeRunnerArtifactUpdatedEvent,
  type CodeRunnerFixContext,
  type ExecutableScriptArtifact,
} from "../../../shell/api/codeRunnerTypes.ts";
import { registerLayer } from "../../../lib/mapLayers/mapLayerRegistry.ts";
import type {
  BboxTuple,
  MapLayerInput,
  MapLayerProvenance,
  MapLayerRenderSpec,
  MapWorkspaceId,
} from "../../../lib/mapLayers/types.ts";

function isBbox(raw: unknown): raw is BboxTuple {
  return Array.isArray(raw) && raw.length === 4 && raw.every((v) => typeof v === "number" && Number.isFinite(v));
}

function extractBbox(raw: unknown, artifact: ExecutableScriptArtifact): BboxTuple | null {
  if (isBbox(raw)) return [raw[0], raw[1], raw[2], raw[3]];
  if (artifact.target.kind === "cloud_gee" && isBbox(artifact.target.bbox)) return [...artifact.target.bbox];
  const param = artifact.parameters.find((p) => p.value_type === "bbox" && isBbox(p.value));
  return param && isBbox(param.value) ? [...param.value] : null;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
}

function buildSourceLayerInput(
  sourceKind: "geo_compute" | "gee_cloud",
  id: string,
  title: string,
  renderSpec: MapLayerRenderSpec,
  bbox: BboxTuple | null,
  provenance: Partial<MapLayerProvenance>,
  rec: Record<string, unknown>,
  defaultOp: string,
): MapLayerInput {
  const base = {
    id,
    title,
    renderKind: renderSpec.renderKind,
    renderSpec,
    bbox,
    stats: asRecord(rec.stats),
    provenance,
  };
  if (sourceKind === "gee_cloud") {
    return {
      ...base,
      sourceKind: "gee_cloud",
      datasetId: typeof rec.dataset_id === "string" ? rec.dataset_id : "gee_script",
      operation: typeof rec.operation === "string" ? rec.operation : defaultOp,
      unit: typeof rec.unit === "string" ? rec.unit : "",
    };
  }
  return {
    ...base,
    sourceKind: "geo_compute",
    operation: typeof rec.operation === "string" ? rec.operation : defaultOp,
    outputPath: typeof rec.output_path === "string" ? rec.output_path : null,
  };
}

function resolveLayerInput(
  artifact: ExecutableScriptArtifact,
  event: CodeRunnerArtifactUpdatedEvent,
  rec: Record<string, unknown>,
  index: number,
): MapLayerInput | null {
  const sourceKind = event.source_kind === "gee_cloud" ? "gee_cloud" : "geo_compute";
  const layerKey =
    (typeof rec.layer_key === "string" && rec.layer_key.trim()) ||
    (typeof rec.id === "string" && rec.id.trim()) ||
    (typeof rec.kind === "string" && rec.kind.trim() ? `${rec.kind.trim()}_${index}` : `layer_${index}`);
  const id = buildCodeRunnerLayerId(sourceKind, artifact.script_id, layerKey);
  const title = (typeof rec.title === "string" && rec.title.trim()) || artifact.title || artifact.script_rel_path;
  const bbox = extractBbox(rec.bbox ?? rec.bounds, artifact);
  const provenance: Partial<MapLayerProvenance> = {
    agentSessionId: artifact.session_id ?? null,
    agentRunId: event.run_id,
    toolName: "code_runner_execute",
    artifactId: event.lineage_entry_id ?? artifact.script_id,
    localPath: typeof rec.output_path === "string" ? rec.output_path : artifact.script_rel_path,
    operation: typeof rec.operation === "string" ? rec.operation : "script_run",
    createdAt: Date.now(),
  };

  if (typeof rec.tile_url_template === "string" && rec.tile_url_template.trim()) {
    return buildSourceLayerInput(
      sourceKind, id, title,
      {
        renderKind: "raster_tiles",
        tileUrlTemplate: rec.tile_url_template.trim(),
        previewDataUrl: typeof rec.preview_data_url === "string" ? rec.preview_data_url : null,
        bounds: bbox,
      },
      bbox, provenance, rec, sourceKind === "gee_cloud" ? "gee_script_run" : "python_script_run",
    );
  }
  const geojson = asRecord(rec.geojson ?? rec.data);
  if (geojson) {
    return buildSourceLayerInput(
      sourceKind, id, title,
      { renderKind: "vector_geojson", data: geojson },
      bbox, provenance, rec, sourceKind === "gee_cloud" ? "gee_script_vector" : "python_script_vector",
    );
  }
  const imageUrl =
    (typeof rec.image_url === "string" && rec.image_url.trim()) ||
    (typeof rec.preview_data_url === "string" && rec.preview_data_url.trim()) || "";
  if (imageUrl && bbox) {
    return buildSourceLayerInput(
      sourceKind, id, title,
      { renderKind: "raster_image", imageUrl, bounds: bbox },
      bbox, provenance, rec, sourceKind === "gee_cloud" ? "gee_script_raster" : "python_script_raster",
    );
  }
  return null;
}

/** Upserts Code Runner spatial outputs into MapLayerRegistry with real sourceKind and preserved style. */
export function upsertCodeRunnerArtifactsToMapLayerRegistry(
  workspaceId: MapWorkspaceId,
  artifact: ExecutableScriptArtifact,
  event: CodeRunnerArtifactUpdatedEvent,
  options?: { autoZoom?: boolean },
): number {
  const sourceKind = event.source_kind === "gee_cloud" ? "gee_cloud" : "geo_compute";
  const records = Array.isArray(event.layer_records) ? event.layer_records : [];
  let upserted = 0;

  for (let i = 0; i < records.length; i += 1) {
    const rec = asRecord(records[i]);
    const input = rec ? resolveLayerInput(artifact, event, rec, i) : null;
    if (!input) continue;
    registerLayer(workspaceId, input, { autoZoom: options?.autoZoom ?? false, placeOnTop: true, preserveExistingStyle: true });
    upserted += 1;
  }

  if (upserted === 0 && sourceKind === "geo_compute" && Array.isArray(event.files)) {
    const spatialFile = event.files.find((f) => {
      const k = (f.kind ?? "").toLowerCase();
      const p = (f.rel_path ?? "").toLowerCase();
      return k === "geotiff" || k === "geojson" || k === "png" || /\.(tiff?|geojson|png)$/.test(p);
    });
    if (spatialFile) {
      const bbox = extractBbox(null, artifact);
      const isVector = (spatialFile.kind ?? "").toLowerCase() === "geojson" || spatialFile.rel_path.toLowerCase().endsWith(".geojson");
      registerLayer(
        workspaceId,
        {
          id: buildCodeRunnerLayerId("geo_compute", artifact.script_id, spatialFile.rel_path),
          sourceKind: "geo_compute",
          title: artifact.title || spatialFile.rel_path,
          renderKind: isVector ? "vector_geojson" : "raster_image",
          renderSpec: isVector
            ? { renderKind: "vector_geojson", data: { type: "FeatureCollection", features: [] } }
            : { renderKind: "raster_image", imageUrl: spatialFile.rel_path, bounds: bbox ?? [-180, -85, 180, 85] },
          bbox,
          operation: "python_script_run",
          outputPath: spatialFile.rel_path,
          provenance: {
            agentSessionId: artifact.session_id ?? null,
            agentRunId: event.run_id,
            toolName: "code_runner_execute",
            artifactId: event.lineage_entry_id ?? artifact.script_id,
            localPath: spatialFile.rel_path,
            operation: "python_script_run",
            createdAt: Date.now(),
          },
        },
        { autoZoom: options?.autoZoom ?? false, placeOnTop: true, preserveExistingStyle: true },
      );
      upserted += 1;
    }
  }
  return upserted;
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
