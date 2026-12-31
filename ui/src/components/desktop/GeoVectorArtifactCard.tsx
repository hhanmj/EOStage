import React, { useEffect, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  Layers,
  Loader2,
  Map as MapIcon,
  Shapes,
  ShieldAlert,
} from "lucide-react";
import { useI18n } from "@/i18n";
import {
  geoVectorArtifactGet,
  pushGeoVectorLayerToMap,
  type GeoVectorArtifactRecord,
  type GeoVectorFeatureCounts,
} from "@/lib/geoVectorClient";
import type { MapWorkspaceId } from "@/lib/mapLayers/unifiedTypes";

export interface GeoVectorArtifactCardProps {
  toolId: string;
  summary: Record<string, any>;
  sessionId?: string | null;
  /** Originating stream event seq used for turn-truncation rollback of pushed layers. */
  eventSeq?: number | null;
  runId?: string | null;
  mapWorkspaceId?: MapWorkspaceId;
  onViewOnMap?: () => void;
}

function readFeatureCounts(
  summary: Record<string, any>,
  artifact: GeoVectorArtifactRecord | null
): GeoVectorFeatureCounts | null {
  const raw = artifact?.manifest?.feature_counts ?? summary?.feature_counts;
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const polygons = Number(raw.polygons ?? 0) || 0;
  const lines = Number(raw.lines ?? 0) || 0;
  const points = Number(raw.points ?? 0) || 0;
  const total = Number(raw.total ?? polygons + lines + points) || polygons + lines + points;
  return { polygons, lines, points, total };
}

export function GeoVectorArtifactCard({
  toolId,
  summary,
  eventSeq = null,
  mapWorkspaceId = "manual",
  onViewOnMap,
}: GeoVectorArtifactCardProps) {
  const { t } = useI18n();
  const jobId = typeof summary?.job_id === "string" ? summary.job_id.trim() : "";
  const isPrepare = toolId === "geo_vector_prepare";
  const expectedPrepareRevision =
    typeof summary?.prepare_revision === "string" ? summary.prepare_revision.trim() : "";
  const expectedArtifactRevision =
    typeof summary?.artifact_revision === "string" ? summary.artifact_revision.trim() : "";
  const summaryRevisionKey = JSON.stringify([
    expectedPrepareRevision || null,
    expectedArtifactRevision || null,
    summary?.status ?? null,
    summary?.overview_rel ?? null,
    summary?.feature_counts?.total ?? null,
    summary?.feature_counts?.polygons ?? null,
    summary?.feature_counts?.lines ?? null,
    summary?.feature_counts?.points ?? null,
  ]);

  const [artifact, setArtifact] = useState<GeoVectorArtifactRecord | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [pushedToMap, setPushedToMap] = useState(false);

  const confirmRequired =
    artifact?.confirm_required === true ||
    summary?.confirm_required === true ||
    summary?.status === "confirm_required";

  useEffect(() => {
    setArtifact(null);
    setLoadError(null);
    setPushedToMap(false);
    if (!jobId) {
      setLoading(false);
      return;
    }
    let cancelled = false;
    setLoading(true);
    geoVectorArtifactGet(jobId, expectedPrepareRevision || null)
      .then((rec) => {
        if (cancelled) return;
        const recJobId = typeof rec.job_id === "string" ? rec.job_id.trim() : "";
        if (recJobId !== jobId) {
          setLoadError(`JOB_ID_MISMATCH: expected ${jobId}`);
          return;
        }
        const recPrepareRev =
          typeof rec.prepare_revision === "string" ? rec.prepare_revision.trim() : "";
        if (expectedPrepareRevision && recPrepareRev !== expectedPrepareRevision) {
          setLoadError(
            `PREPARE_REVISION_MISMATCH: expected ${expectedPrepareRevision}, got ${recPrepareRev || "none"}`,
          );
          return;
        }
        const recArtifactRev =
          typeof rec.artifact_revision === "string" ? rec.artifact_revision.trim() : "";
        if (!isPrepare && expectedArtifactRevision && recArtifactRev !== expectedArtifactRevision) {
          setLoadError(
            `ARTIFACT_REVISION_MISMATCH: expected ${expectedArtifactRevision}, got ${recArtifactRev || "none"}`,
          );
          return;
        }
        setArtifact(rec);
      })
      .catch((err) => {
        if (!cancelled) {
          setLoadError(err instanceof Error ? err.message : String(err));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [jobId, toolId, summaryRevisionKey, expectedPrepareRevision, expectedArtifactRevision, isPrepare]);

  const counts = readFeatureCounts(summary, artifact);
  const crs = String(artifact?.crs ?? summary?.crs ?? "").trim();
  const metricCrs = String(artifact?.metric_crs ?? summary?.metric_crs ?? "").trim();
  const nativeGsd =
    typeof artifact?.native_gsd_m === "number"
      ? artifact.native_gsd_m
      : typeof summary?.native_gsd_m === "number"
        ? summary.native_gsd_m
        : null;
  const previewGsd =
    typeof artifact?.effective_preview_gsd_m === "number"
      ? artifact.effective_preview_gsd_m
      : typeof summary?.effective_preview_gsd_m === "number"
        ? summary.effective_preview_gsd_m
        : null;
  const tileCount =
    typeof artifact?.tile_count === "number"
      ? artifact.tile_count
      : typeof summary?.tile_count === "number"
        ? summary.tile_count
        : null;
  const autoTileCap =
    typeof artifact?.auto_tile_cap === "number"
      ? artifact.auto_tile_cap
      : typeof summary?.auto_tile_cap === "number"
        ? summary.auto_tile_cap
        : 16;
  const limitations: string[] = Array.isArray(artifact?.known_limitations)
    ? artifact.known_limitations.filter((s): s is string => typeof s === "string" && s.length > 0)
    : Array.isArray(summary?.known_limitations)
      ? summary.known_limitations.filter((s): s is string => typeof s === "string" && s.length > 0)
      : [];
  const outputFiles: string[] = Array.isArray(artifact?.output_files)
    ? artifact.output_files.filter((s): s is string => typeof s === "string" && s.length > 0)
    : Array.isArray(summary?.output_files)
      ? summary.output_files.filter((s): s is string => typeof s === "string" && s.length > 0)
      : [];
  const stitchedMerges = Number(
    artifact?.manifest?.stitched_seam_merges ?? summary?.stitched_seam_merges ?? 0
  );

  const previewUrl = isPrepare
    ? artifact?.overview_data_url ?? artifact?.qa_overlay_data_url ?? null
    : artifact?.qa_overlay_data_url ?? artifact?.overview_data_url ?? null;

  const hasMapFeatures = Boolean(
    artifact &&
      ((artifact.features_geojson_4326?.features?.length ?? 0) > 0 ||
        (artifact.boundaries_geojson?.features?.length ?? 0) > 0)
  );

  const handlePushToMap = () => {
    if (!artifact) return;
    const title = t("agent.geoVector.mapLayerTitle", {
      profile: artifact.target_profile || "generic",
      id: artifact.job_id,
    });
    const ok = pushGeoVectorLayerToMap(artifact, title, mapWorkspaceId, {
      createdAtEventSeq: eventSeq,
    });
    if (ok) {
      setPushedToMap(true);
      onViewOnMap?.();
    }
  };

  return (
    <div
      data-testid="geo-vector-artifact-card"
      className="w-full rounded-sp-card border border-sp-line bg-sp-surface p-3 flex flex-col gap-3"
    >
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-sp-divider pb-2">
        <div className="flex items-center gap-2 min-w-0">
          <Shapes className="h-4 w-4 text-sp-accent shrink-0" aria-hidden="true" />
          <span className="text-sm font-semibold text-sp-text truncate">
            {isPrepare
              ? t("agent.geoVector.prepareCardTitle")
              : t("agent.geoVector.vectorizeCardTitle")}
          </span>
          {jobId && (
            <span className="font-mono text-xs text-sp-text-muted truncate">{jobId}</span>
          )}
        </div>
        <span
          data-testid="geo-vector-status-badge"
          className={
            confirmRequired
              ? "rounded-sp-sm bg-sp-warning-bg text-sp-warning-text px-2 py-1 text-xs font-semibold shrink-0"
              : isPrepare
                ? "rounded-sp-sm bg-sp-surface-muted border border-sp-line text-sp-text-secondary px-2 py-1 text-xs font-semibold shrink-0"
                : "rounded-sp-sm bg-sp-warning-bg text-sp-warning-text px-2 py-1 text-xs font-semibold shrink-0"
          }
        >
          {confirmRequired
            ? t("agent.geoVector.tileCapBadge")
            : isPrepare
              ? t("agent.geoVector.preparedBadge")
              : t("agent.geoVector.unverifiedBadge")}
        </span>
      </div>

      {/* Tile-cap preflight warning */}
      {confirmRequired && (
        <div
          data-testid="geo-vector-tile-cap-warning"
          className="rounded-sp-md border border-sp-line bg-sp-warning-bg p-3 flex items-start gap-2 text-xs text-sp-warning-text"
        >
          <AlertTriangle className="h-4 w-4 shrink-0 mt-0" aria-hidden="true" />
          <div className="flex flex-col gap-1">
            <span className="font-semibold">
              {t("agent.geoVector.tileCapTitle", {
                count: tileCount ?? 0,
                cap: autoTileCap,
              })}
            </span>
            <span>{t("agent.geoVector.tileCapHint")}</span>
          </div>
        </div>
      )}

      {/* Provenance & metrics strip */}
      <div className="rounded-sp-md border border-sp-line bg-sp-surface-muted px-3 py-2 flex flex-wrap items-center gap-3 text-xs text-sp-text-secondary tabular-nums">
        {crs && (
          <span>
            {t("agent.geoVector.crsLabel", {
              crs: metricCrs && metricCrs !== crs ? `${crs} → ${metricCrs}` : crs,
            })}
          </span>
        )}
        {previewGsd !== null && (
          <span>
            {t("agent.geoVector.gsdLabel", {
              preview: previewGsd.toFixed(2),
              native: (nativeGsd ?? previewGsd).toFixed(2),
            })}
          </span>
        )}
        {tileCount !== null && (
          <span>{t("agent.geoVector.tilesLabel", { count: tileCount })}</span>
        )}
        {counts && (
          <span data-testid="geo-vector-feature-counts" className="font-semibold text-sp-text">
            {t("agent.geoVector.featureCountsSummary", {
              polygons: counts.polygons,
              lines: counts.lines,
              points: counts.points,
            })}
          </span>
        )}
        {stitchedMerges > 0 && (
          <span>{t("agent.geoVector.seamStitchedLabel", { count: stitchedMerges })}</span>
        )}
      </div>

      {/* QA Overlay or Overview Preview */}
      {loading && !previewUrl && (
        <div className="flex items-center gap-2 text-xs text-sp-text-muted py-2">
          <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
          <span>{t("agent.geoVector.loadingPreview")}</span>
        </div>
      )}

      {previewUrl && (
        <div className="flex flex-col gap-2">
          <div className="overflow-hidden rounded-sp-md border border-sp-line bg-sp-surface-muted">
            <img
              data-testid="geo-vector-qa-preview-img"
              src={previewUrl}
              alt={
                isPrepare
                  ? t("agent.geoVector.overviewPreviewAlt")
                  : t("agent.geoVector.qaOverlayAlt")
              }
              className="w-full max-h-[320px] object-contain block"
            />
          </div>
          {!isPrepare && (
            <div className="text-xs text-sp-text-muted">
              {t("agent.geoVector.qaLegendHint")}
            </div>
          )}
        </div>
      )}

      {loadError && !previewUrl && (
        <div className="flex items-center gap-2 text-xs text-sp-danger-text">
          <ShieldAlert className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span>{t("agent.geoVector.loadError", { error: loadError })}</span>
        </div>
      )}

      {/* Known limitations */}
      {limitations.length > 0 && (
        <div className="rounded-sp-md border border-sp-line bg-sp-surface-muted px-3 py-2 flex flex-col gap-1 text-xs text-sp-text-secondary">
          <span className="font-semibold text-sp-text">
            {t("agent.geoVector.limitationsHeading")}
          </span>
          <ul className="list-disc pl-4 flex flex-col gap-1">
            {limitations.map((item, idx) => (
              <li key={idx}>{item}</li>
            ))}
          </ul>
        </div>
      )}

      {/* Output basenames + Map Overlay Action */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        {outputFiles.length > 0 ? (
          <div className="flex flex-wrap items-center gap-1 text-xs text-sp-text-muted font-mono min-w-0">
            <Layers className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span className="truncate">{outputFiles.join(" · ")}</span>
          </div>
        ) : (
          <span />
        )}
        {!confirmRequired && (
          <button
            type="button"
            data-testid="geo-vector-push-map-btn"
            disabled={!hasMapFeatures}
            onClick={handlePushToMap}
            className="h-8 px-3 rounded-sp-md bg-sp-accent-fill text-white text-[13px] font-semibold inline-flex items-center gap-2 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed shrink-0"
          >
            {pushedToMap ? (
              <>
                <CheckCircle2 className="h-3.5 w-3.5" aria-hidden="true" />
                <span>{t("agent.geoVector.pushedToMapBtn")}</span>
              </>
            ) : (
              <>
                <MapIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>{t("agent.geoVector.pushToMapBtn")}</span>
              </>
            )}
          </button>
        )}
      </div>
    </div>
  );
}
