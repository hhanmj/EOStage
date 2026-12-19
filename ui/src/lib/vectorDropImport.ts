import { useEffect, useId, useRef, type RefObject } from "react";
import { LOCALES, t } from "@/i18n";
import { MESSAGES } from "@/i18n/locales";
import { formatBridgeErrorValue } from "@/lib/bridgeErrorFormat";
import {
  AOI_IMPORT_CANCELLED_CODE,
  previewAoiFile,
  previewAoiFileBundle,
  previewAoiFileBytes,
  setWorkingAoiGeojsonFeatures,
  type AoiPreviewOk,
  type Bbox,
  type Json,
} from "@/lib/bridge";
import { getDesktopShellBridge } from "@/lib/desktopShellBridge";
import {
  subscribeDesktopHostEvent,
  type WorkbenchFileDropEvent,
} from "@/lib/desktopHostEvents";
import { extractWgs84RingsAndBbox } from "@/lib/opticalAoiClipLogic";
import { isTauriDesktopHost } from "@/lib/bridge";
import {
  isAcceptedVectorFileName,
  vectorAoiDisplayName,
} from "@/shell/api/agentComposerLogic";
import { bboxArrayToBbox, readFileAsBase64 } from "@/shell/api/vectorAoiImport";

export const VECTOR_FILE_DIALOG_FILTERS = [
  "矢量文件 (*.geojson;*.json;*.kml;*.kmz;*.shp;*.zip)",
] as const;

const SHAPEFILE_SIDECAR_EXTENSIONS = new Set([
  ".dbf",
  ".shx",
  ".prj",
  ".cpg",
  ".sbn",
  ".sbx",
]);

function fileExtensionLower(nameOrPath: string): string {
  const clean = nameOrPath.trim().split(/[\\/]/).pop() || "";
  const dot = clean.lastIndexOf(".");
  return dot > 0 && dot < clean.length - 1 ? clean.slice(dot).toLowerCase() : "";
}

function isVectorOrSidecarFileName(nameOrPath: string): boolean {
  return (
    isAcceptedVectorFileName(nameOrPath) ||
    SHAPEFILE_SIDECAR_EXTENSIONS.has(fileExtensionLower(nameOrPath))
  );
}

export function pickPrimaryVectorPath(paths: readonly string[]): string | null {
  const accepted = paths.filter((p) => isAcceptedVectorFileName(p));
  if (accepted.length === 0) return null;
  const shp = accepted.find((p) => fileExtensionLower(p) === ".shp");
  if (shp) return shp;
  const zip = accepted.find((p) => fileExtensionLower(p) === ".zip");
  return zip ?? accepted[0] ?? null;
}

export type VectorImportFailure = { ok: false; error: string; code?: string | null; context?: string };

function isGenericUnavailableText(text: string): boolean {
  const trimmed = text.trim();
  if (!trimmed) return false;
  return LOCALES.some(
    (locale) =>
      trimmed === MESSAGES[locale].errors.messageKeys.application_service.unavailable
      || trimmed === MESSAGES[locale].errors.bridge.V3_APPLICATION_UNAVAILABLE
      || trimmed === MESSAGES[locale].mapWorkbench.desktop.uncertainBridgeResponse,
  );
}

export function vectorImportErrorMessage(err: unknown, fallback: string): string {
  if (typeof err === "string" && err.trim()) {
    return err.trim();
  }
  if (err instanceof Error && err.message.trim()) {
    return err.message.trim();
  }
  if (err && typeof err === "object") {
    const record = err as Record<string, unknown>;
    const code = typeof record.code === "string" ? record.code.trim() : "";
    const rawMessage = typeof record.error === "string" ? record.error.trim() : typeof record.message === "string" ? record.message.trim() : "";
    const rawContext = typeof record.context === "string" ? record.context.trim() : "";
    const hasAoiContextPrefix = /^(?:AOI_GEOMETRY_INVALID|AOI_FORMAT_UNSUPPORTED)\s*:/.test(rawContext);

    // Genuine IPC/backend unavailability must remain distinguishable from AOI geometry errors.
    if (code === "V3_APPLICATION_UNAVAILABLE" && !hasAoiContextPrefix) {
      return rawMessage || t("errors.messageKeys.application_service.unavailable");
    }

    if (code && rawContext) {
      const formatted = formatBridgeErrorValue({ code, error: rawMessage, context: rawContext });
      const isGeneric = LOCALES.some((locale) => formatted === MESSAGES[locale].errors.bridgeText.generic);
      if (formatted && !isGeneric && !isGenericUnavailableText(formatted)) {
        return formatted;
      }
    }
    if (rawContext) {
      const formatted = formatBridgeErrorValue({
        code: code || "AOI_PREVIEW_INVALID",
        error: rawMessage,
        context: rawContext,
      });
      const isGeneric = LOCALES.some((locale) => formatted === MESSAGES[locale].errors.bridgeText.generic);
      if (formatted && !isGeneric && !isGenericUnavailableText(formatted)) {
        return formatted;
      }
      return fallback;
    }
    if (rawMessage && (!isGenericUnavailableText(rawMessage) || !code)) {
      return rawMessage;
    }
  }
  return fallback;
}

export type VectorPreviewResult =
  | { ok: true; preview: AoiPreviewOk; primaryFile: string }
  | VectorImportFailure;

function previewFailure(error: string, code?: string | null, context?: string): VectorImportFailure {
  const detail = vectorImportErrorMessage(
    { error, code, context },
    t("errors.bridgeText.aoiImportFailedFallback"),
  );
  return { ok: false, error: detail, code, context };
}

export async function previewVectorFromHtml5Files(
  fileList: FileList | readonly File[],
): Promise<VectorPreviewResult> {
  const files = Array.from(fileList).filter((f) => isVectorOrSidecarFileName(f.name));
  const primaryFile = files.find((f) => isAcceptedVectorFileName(f.name));
  if (!primaryFile) {
    return previewFailure("请拖入 .shp（可连同 .dbf/.shx/.prj）、.zip、.geojson、.json、.kml 或 .kmz 矢量文件。");
  }
  const primaryExt = fileExtensionLower(primaryFile.name);
  const useBundle = files.length > 1 || primaryExt === ".shp";
  const preview = useBundle
    ? await previewAoiFileBundle(
        await Promise.all(
          files.map(async (f) => ({ name: f.name, base64: await readFileAsBase64(f) })),
        ),
      )
    : await previewAoiFileBytes(primaryFile.name, await readFileAsBase64(primaryFile));
  if (!preview.ok) return previewFailure(preview.error, preview.code, preview.context);
  return { ok: true, preview, primaryFile: primaryFile.name };
}

export type VectorDropImportResult =
  | { ok: true; geometry: Record<string, unknown>; bbox: Bbox; label: string }
  | VectorImportFailure;

function featureIdsFromPreview(preview: AoiPreviewOk): string[] {
  if (!Array.isArray(preview.features)) return [];
  return preview.features.map(
    (f) => f.id || (f.properties?.id as string) || String(f.index ?? 0),
  );
}

function cancelledVectorImport(): VectorImportFailure {
  return { ok: false, error: "AOI import superseded", code: AOI_IMPORT_CANCELLED_CODE };
}

async function normalizeOrPersistPreview(
  preview: AoiPreviewOk,
  fallbackName: string,
  persistWorkingAoi: boolean,
  selectedFeatureIds?: string[],
  displayName?: string,
  shouldCommit?: () => boolean,
): Promise<VectorDropImportResult> {
  if (shouldCommit && !shouldCommit()) {
    return cancelledVectorImport();
  }
  if (!preview.geojson) {
    return { ok: false, error: "矢量文件中没有可用的多边形边界。" };
  }
  const featureIds = selectedFeatureIds ?? featureIdsFromPreview(preview);
  const label = displayName || vectorAoiDisplayName(preview.file_name || fallbackName) || "矢量研究区";
  const nameField = preview.display_field || "";

  if (persistWorkingAoi) {
    const result = await setWorkingAoiGeojsonFeatures(
      preview.geojson,
      featureIds,
      nameField,
      "merge",
      label,
      shouldCommit ? { shouldCommit } : undefined,
    );
    if (shouldCommit && !shouldCommit()) {
      return cancelledVectorImport();
    }
    if (!result.ok) {
      return {
        ok: false,
        error: result.error || "矢量范围保存失败。",
        code: result.code,
        context: result.context,
      };
    }
    const bbox = bboxArrayToBbox(result.bbox);
    const geom = result.geometry as Record<string, unknown> | undefined;
    if (!bbox || !geom) {
      return { ok: false, error: "无法解析归一化后的矢量外包框。" };
    }
    return {
      ok: true,
      geometry: geom,
      bbox,
      label: result.display_name || label,
    };
  }

  let normalizedGeom: Json = preview.geojson;
  if (!isTauriDesktopHost() && selectedFeatureIds) {
    const allIds = featureIdsFromPreview(preview);
    const sourceFeatures = (preview.geojson as { features?: Json[] }).features ?? [];
    normalizedGeom = {
      type: "FeatureCollection",
      features: sourceFeatures.filter((_, index) => selectedFeatureIds.includes(allIds[index])),
    } as Json;
  }
  let resolvedBbox: Bbox | null = null;
  if (isTauriDesktopHost()) {
    const normalizer = getDesktopShellBridge().application.aoiNormalize;
    if (typeof normalizer !== "function") {
      return { ok: false, error: "当前桌面 API 未暴露 AOI 归一化接口", code: "GUI003" };
    }
    const normalized = await normalizer({
      geojson: preview.geojson,
      feature_ids: featureIds,
      name_field: nameField,
      download_mode: "merge",
    });
    if (shouldCommit && !shouldCommit()) {
      return cancelledVectorImport();
    }
    if (!normalized || typeof normalized !== "object") {
      return { ok: false, error: t("errors.bridgeText.aoiNormalizeFailedFallback"), code: "AOI_NORMALIZE_INVALID" };
    }
    const rec = normalized as Record<string, unknown>;
    if (rec.ok === false) {
      const code = typeof rec.code === "string" ? rec.code : undefined;
      const context = typeof rec.context === "string" ? rec.context : undefined;
      return {
        ok: false,
        error: vectorImportErrorMessage(rec, t("errors.bridgeText.aoiNormalizeFailedFallback")),
        code,
        context,
      };
    }
    if (rec.geometry && typeof rec.geometry === "object") {
      normalizedGeom = rec.geometry as Json;
    } else if (rec.aoi_geojson && typeof rec.aoi_geojson === "object") {
      normalizedGeom = rec.aoi_geojson as Json;
    } else if (rec.geojson && typeof rec.geojson === "object" && (rec.geojson as { type?: unknown }).type !== "FeatureCollection") {
      normalizedGeom = rec.geojson as Json;
    } else {
      return { ok: false, error: "AOI 归一化未返回有效的 Polygon 或 MultiPolygon 几何", code: "AOI_NORMALIZE_INVALID" };
    }
    resolvedBbox = bboxArrayToBbox(rec.bbox);
  }
  if (!resolvedBbox) {
    const extracted = extractWgs84RingsAndBbox(normalizedGeom, null);
    if (extracted) {
      const [west, south, east, north] = extracted.aoiBboxWgs84;
      resolvedBbox = { west, south, east, north, crs: "EPSG:4326" };
    } else if (preview.features?.[0]?.bbox) {
      resolvedBbox = preview.features[0].bbox;
    }
  }
  if (!resolvedBbox || !normalizedGeom || typeof normalizedGeom !== "object") {
    return { ok: false, error: "无法从矢量文件中解析有效地理范围。" };
  }
  return {
    ok: true,
    geometry: normalizedGeom as Record<string, unknown>,
    bbox: resolvedBbox,
    label,
  };
}

export async function importVectorPreview(
  preview: AoiPreviewOk,
  fallbackName: string,
  options: { persistWorkingAoi: boolean; featureIds?: string[]; displayName?: string; shouldCommit?: () => boolean },
): Promise<VectorDropImportResult> {
  if (options.shouldCommit && !options.shouldCommit()) return cancelledVectorImport();
  if (!preview.geojson) return { ok: false, error: "矢量文件中没有可用的多边形边界。" };
  return normalizeOrPersistPreview(
    preview,
    fallbackName,
    options.persistWorkingAoi,
    options.featureIds,
    options.displayName,
    options.shouldCommit,
  );
}

export async function previewVectorFromNativePaths(paths: readonly string[]): Promise<VectorPreviewResult> {
  const primaryPath = pickPrimaryVectorPath(paths);
  if (!primaryPath) return previewFailure("请拖入 .shp、.zip (Shapefile 压缩包)、.geojson、.json、.kml 或 .kmz 矢量文件。");
  const preview = await previewAoiFile(primaryPath);
  if (!preview.ok) return previewFailure(preview.error, preview.code, preview.context);
  return { ok: true, preview, primaryFile: primaryPath };
}

export async function importVectorFromNativePaths(
  paths: readonly string[],
  options: { persistWorkingAoi: boolean; shouldCommit?: () => boolean },
): Promise<VectorDropImportResult> {
  if (options.shouldCommit && !options.shouldCommit()) return cancelledVectorImport();
  const primaryPath = pickPrimaryVectorPath(paths);
  if (!primaryPath) {
    return previewFailure("请拖入 .shp、.zip (Shapefile 压缩包)、.geojson、.json、.kml 或 .kmz 矢量文件。");
  }
  const preview = await previewAoiFile(primaryPath);
  if (options.shouldCommit && !options.shouldCommit()) return cancelledVectorImport();
  if (!preview.ok) return previewFailure(preview.error, preview.code, preview.context);
  return normalizeOrPersistPreview(preview, primaryPath, options.persistWorkingAoi, undefined, undefined, options.shouldCommit);
}

export async function importVectorFromHtml5Files(
  fileList: FileList | readonly File[],
  options: { persistWorkingAoi: boolean; shouldCommit?: () => boolean },
): Promise<VectorDropImportResult> {
  if (options.shouldCommit && !options.shouldCommit()) return cancelledVectorImport();
  const files = Array.from(fileList).filter((f) => isVectorOrSidecarFileName(f.name));
  const result = await previewVectorFromHtml5Files(files);
  if (options.shouldCommit && !options.shouldCommit()) return cancelledVectorImport();
  if (!result.ok) return result;
  return normalizeOrPersistPreview(result.preview, result.primaryFile, options.persistWorkingAoi, undefined, undefined, options.shouldCommit);
}

type NativeDropRegistration = {
  id: string;
  priority: number;
  containerRef?: RefObject<HTMLElement | null>;
};

const activeNativeDropTargets = new Map<string, NativeDropRegistration>();

function isHighestPriorityInSet(
  id: string,
  candidates: readonly NativeDropRegistration[],
): boolean {
  const own = candidates.find((item) => item.id === id);
  if (!own) return false;
  for (const other of candidates) {
    if (other.priority > own.priority) return false;
  }
  return true;
}

function resolveNativeDropTargetHit(
  id: string,
  payload: WorkbenchFileDropEvent,
): boolean {
  const own = activeNativeDropTargets.get(id);
  if (!own) return false;
  const all = Array.from(activeNativeDropTargets.values());
  const pos = payload.position;
  const hasValidPosition =
    pos != null &&
    typeof pos.x === "number" &&
    typeof pos.y === "number" &&
    Number.isFinite(pos.x) &&
    Number.isFinite(pos.y);

  if (hasValidPosition) {
    const scale =
      typeof payload.scaleFactor === "number" &&
      Number.isFinite(payload.scaleFactor) &&
      payload.scaleFactor > 0
        ? payload.scaleFactor
        : typeof window !== "undefined" &&
            typeof window.devicePixelRatio === "number" &&
            window.devicePixelRatio > 0
          ? window.devicePixelRatio
          : 1;
    const cssX = pos.x / scale;
    const cssY = pos.y / scale;
    const bounded = all.filter((entry) => {
      const el = entry.containerRef?.current;
      if (!el || typeof el.getBoundingClientRect !== "function") return false;
      const rect = el.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    });
    if (bounded.length > 0) {
      const hits = bounded.filter((entry) => {
        const rect = entry.containerRef!.current!.getBoundingClientRect();
        return (
          cssX >= rect.left &&
          cssX <= rect.right &&
          cssY >= rect.top &&
          cssY <= rect.bottom
        );
      });
      if (hits.length > 0) {
        return isHighestPriorityInSet(id, hits);
      }
      // Position fell outside every bounded region: only allow unbounded fallbacks.
      const fallbacks = all.filter((entry) => !bounded.includes(entry));
      if (fallbacks.length === 0) return false;
      return isHighestPriorityInSet(id, fallbacks);
    }
  }

  return isHighestPriorityInSet(id, all);
}

export function useNativeVectorDropTarget({
  enabled,
  priority,
  containerRef,
  onHoverChange,
  onPathsDropped,
}: {
  enabled: boolean;
  priority: number;
  containerRef?: RefObject<HTMLElement | null>;
  onHoverChange: (hovered: boolean) => void;
  onPathsDropped: (paths: readonly string[]) => void;
}) {
  const targetId = useId();
  const hoverCbRef = useRef(onHoverChange);
  const dropCbRef = useRef(onPathsDropped);
  const containerRefHolder = useRef(containerRef);
  hoverCbRef.current = onHoverChange;
  dropCbRef.current = onPathsDropped;
  containerRefHolder.current = containerRef;

  useEffect(() => {
    if (!enabled) {
      activeNativeDropTargets.delete(targetId);
      hoverCbRef.current(false);
      return;
    }
    activeNativeDropTargets.set(targetId, {
      id: targetId,
      priority,
      containerRef: containerRefHolder.current,
    });
    const unsub = subscribeDesktopHostEvent<WorkbenchFileDropEvent>(
      "workbench:file-drop",
      (payload) => {
        if (!payload || !resolveNativeDropTargetHit(targetId, payload)) {
          hoverCbRef.current(false);
          return;
        }
        if (payload.kind === "hover" || payload.kind === "over") {
          hoverCbRef.current(true);
        } else if (payload.kind === "cancel") {
          hoverCbRef.current(false);
        } else if (payload.kind === "drop") {
          hoverCbRef.current(false);
          if (Array.isArray(payload.paths) && payload.paths.length > 0) {
            dropCbRef.current(payload.paths);
          }
        }
      },
    );
    return () => {
      activeNativeDropTargets.delete(targetId);
      hoverCbRef.current(false);
      unsub();
    };
  }, [enabled, priority, targetId, containerRef]);
}
