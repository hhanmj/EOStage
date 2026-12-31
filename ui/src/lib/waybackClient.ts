import { t } from "../i18n/index.ts";
import {
  cancelWaybackPointDatesBridge,
  inspectWaybackPointDatesDetailedBridge,
  queryOpenGeodata,
} from "./bridge.ts";
import type {
  WaybackPointInspectResponse,
  WaybackProbeZoomResult,
  WaybackReleaseCaptureInfo,
  WaybackScanStatusResponse,
  WaybackVersionsResponse,
} from "./waybackLogic.ts";

export * from "./waybackLogic.ts";

export async function fetchWaybackVersions(
  forceRefresh = false,
): Promise<WaybackVersionsResponse> {
  const res = await queryOpenGeodata({
    dataset: "esri_wayback_versions",
    gee_params: { force_refresh: forceRefresh },
  });
  if (!res || !res.ok) {
    throw new Error(String(res?.error || t("mapWorkbench.wayback.fetchVersionsFailed")));
  }
  return res as unknown as WaybackVersionsResponse;
}

export async function probeWaybackMaxZoom(
  bbox: [number, number, number, number],
  versionId?: string,
): Promise<WaybackProbeZoomResult> {
  const res = await queryOpenGeodata({
    dataset: "esri_wayback_probe_zoom",
    bbox,
    gee_params: versionId ? { version_id: versionId } : undefined,
  });
  if (!res || !res.ok) {
    throw new Error(String(res?.error || t("mapWorkbench.wayback.probeZoomFailed")));
  }
  return res as unknown as WaybackProbeZoomResult;
}

export async function startWaybackScan(
  bbox: [number, number, number, number],
  zoom: number,
  mode: "fast" | "fine" | "official" = "fast",
  forceRefresh = false,
): Promise<WaybackScanStatusResponse> {
  const res = await queryOpenGeodata({
    dataset: "esri_wayback_scan_start",
    bbox,
    gee_params: { zoom, mode, force_refresh: forceRefresh },
  });
  if (!res || !res.ok) {
    throw new Error(String(res?.error || t("mapWorkbench.wayback.startScanFailed")));
  }
  return res as unknown as WaybackScanStatusResponse;
}

export async function getWaybackScanStatus(
  scanId: string,
): Promise<WaybackScanStatusResponse> {
  const res = await queryOpenGeodata({
    dataset: "esri_wayback_scan_status",
    gee_params: { scan_id: scanId },
  });
  if (!res || !res.ok) {
    throw new Error(String(res?.error || t("mapWorkbench.wayback.scanStatusFailed")));
  }
  return res as unknown as WaybackScanStatusResponse;
}

export async function cancelWaybackScan(scanId: string): Promise<void> {
  await queryOpenGeodata({
    dataset: "esri_wayback_scan_cancel",
    gee_params: { scan_id: scanId },
  }).catch(() => {});
}

export async function inspectWaybackPointDates(params: {
  lon: number;
  lat: number;
  zoom: number;
  releaseIds: readonly number[];
  requestId?: string | null;
}): Promise<WaybackReleaseCaptureInfo[]> {
  const res = await inspectWaybackPointDatesWithMeta(params);
  return res.items;
}

export async function inspectWaybackPointDatesWithMeta(params: {
  lon: number;
  lat: number;
  zoom: number;
  releaseIds: readonly number[];
  requestId?: string | null;
}): Promise<WaybackPointInspectResponse> {
  const cleanIds = Array.from(
    new Set(
      params.releaseIds
        .map((id) => Math.round(Number(id)))
        .filter((id) => Number.isFinite(id) && id > 0),
    ),
  );
  if (
    !Number.isFinite(params.lon) ||
    !Number.isFinite(params.lat) ||
    !Number.isFinite(params.zoom) ||
    cleanIds.length === 0
  ) {
    return {
      items: [],
      inspected_count: 0,
      total_count: 0,
      partial: false,
      timed_out: false,
      cancelled: false,
    };
  }
  const zoom = Math.min(20, Math.max(1, Math.round(params.zoom)));
  try {
    return await inspectWaybackPointDatesDetailedBridge({
      lon: params.lon,
      lat: params.lat,
      zoom,
      release_ids: cleanIds,
      request_id: params.requestId ?? null,
    });
  } catch (err) {
    return {
      items: [],
      inspected_count: 0,
      total_count: cleanIds.length,
      failed_count: cleanIds.length,
      partial: true,
      timed_out: false,
      cancelled: false,
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

export async function cancelWaybackPointDates(requestId: string): Promise<void> {
  const clean = String(requestId ?? "").trim();
  if (!clean) return;
  await cancelWaybackPointDatesBridge(clean).catch(() => {});
}
