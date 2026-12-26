import { useEffect } from "react";
import { MapPinned, TableProperties, X } from "lucide-react";
import { useI18n } from "@/i18n";
import { splitFilenameMiddle } from "@/lib/filenameTruncate";

export interface VectorFeatureInspectorPayload {
  layerId: string;
  layerTitle: string;
  geometryType?: string;
  properties: Record<string, unknown>;
  lon: number;
  lat: number;
  geometry?: Record<string, unknown> | null;
}

export interface VectorFeatureInspectorPopoverProps {
  feature: VectorFeatureInspectorPayload | null;
  onClose: () => void;
  onSetFeatureAsAoi?: (feature: VectorFeatureInspectorPayload) => void;
  maxRows?: number;
  /** Disable global Escape dismissal when hidden or beneath higher-priority modals/popovers. */
  escapeDisabled?: boolean;
}

const DEFAULT_MAX_ROWS = 20;

export function formatPropertyValue(value: unknown): string {
  if (value === null || value === undefined) return "—";
  if (typeof value === "number") {
    if (!Number.isFinite(value)) return "—";
    return Number.isInteger(value) ? String(value) : value.toFixed(4).replace(/\.?0+$/, "");
  }
  if (typeof value === "boolean") return value ? "true" : "false";
  if (typeof value === "string") return value.trim() || "—";
  if (typeof value === "symbol" || typeof value === "bigint") return String(value);
  try {
    const json = JSON.stringify(value);
    if (typeof json === "string") {
      return json.length > 80 ? `${json.slice(0, 77)}…` : json;
    }
  } catch {
    // Fallback for circular or non-serializable values (including Object.create(null))
  }
  return Object.prototype.toString.call(value);
}

function localizeGeometryType(
  geometryType: string | undefined,
  t: ReturnType<typeof useI18n>["t"],
): string {
  const normalized = (geometryType ?? "").toLowerCase();
  if (normalized.includes("polygon")) return t("panels.map.vectorInspectorGeomPolygon");
  if (normalized.includes("line")) return t("panels.map.vectorInspectorGeomLine");
  if (normalized.includes("point")) return t("panels.map.vectorInspectorGeomPoint");
  return t("panels.map.vectorInspectorGeomFeature");
}

function isPolygonGeometry(geometry: Record<string, unknown> | null | undefined, geometryType?: string): boolean {
  const rawType = typeof geometry?.type === "string" ? geometry.type : geometryType ?? "";
  const lower = rawType.toLowerCase();
  return lower === "polygon" || lower === "multipolygon";
}

function resolveDisplayLayerTitle(
  rawTitle: string | undefined,
  t: ReturnType<typeof useI18n>["t"],
): string {
  const trimmed = (rawTitle ?? "").trim();
  if (!trimmed || trimmed.startsWith("eostage-reg-lyr-")) {
    return t("panels.map.vectorInspectorGeomFeature");
  }
  return trimmed;
}

export function VectorFeatureInspectorPopover({
  feature,
  onClose,
  onSetFeatureAsAoi,
  maxRows = DEFAULT_MAX_ROWS,
  escapeDisabled = false,
}: VectorFeatureInspectorPopoverProps) {
  const { t } = useI18n();

  useEffect(() => {
    if (!feature || escapeDisabled) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (
        event.key !== "Escape" ||
        event.defaultPrevented ||
        event.isComposing ||
        event.keyCode === 229
      ) {
        return;
      }
      if (typeof document !== "undefined" && document.querySelector('[aria-modal="true"]')) {
        return;
      }
      event.stopPropagation();
      onClose();
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [feature, escapeDisabled, onClose]);

  if (!feature) return null;

  const safeProps =
    feature.properties &&
    typeof feature.properties === "object" &&
    !Array.isArray(feature.properties)
      ? feature.properties
      : {};
  const entries = Object.entries(safeProps).filter(
    ([key]) => !key.startsWith("__"),
  );
  const visibleEntries = entries.slice(0, maxRows);
  const overflowCount = Math.max(0, entries.length - visibleEntries.length);
  const displayTitle = resolveDisplayLayerTitle(feature.layerTitle, t);
  const [head, tail] = splitFilenameMiddle(displayTitle);
  const canSetAoi =
    Boolean(onSetFeatureAsAoi) &&
    isPolygonGeometry(feature.geometry, feature.geometryType);
  const lonText = Number.isFinite(feature.lon) ? feature.lon.toFixed(5) : "—";
  const latText = Number.isFinite(feature.lat) ? feature.lat.toFixed(5) : "—";

  return (
    <div
      role="dialog"
      aria-label={t("panels.map.vectorInspectorTitle")}
      data-testid="vector-feature-inspector-popover"
      className="pointer-events-auto absolute top-14 right-3 z-[650] w-[280px] max-w-[calc(100%-1.5rem)] rounded-sp-card border border-sp-line bg-sp-surface/95 text-xs text-sp-text shadow-overlay backdrop-blur-xl flex flex-col"
      onPointerDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
      onWheel={(e) => e.stopPropagation()}
    >
      <div className="flex items-center justify-between gap-2 border-b border-sp-divider px-2.5 py-2">
        <div className="min-w-0 flex items-center gap-1.5">
          <TableProperties className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
          <span
            className="min-w-0 flex items-baseline font-medium text-sp-text"
            title={displayTitle}
            data-testid="vector-feature-inspector-title"
          >
            <span className="truncate">{head}</span>
            {tail && <span className="shrink-0 whitespace-nowrap">{tail}</span>}
          </span>
        </div>
        <button
          type="button"
          data-testid="vector-feature-inspector-close"
          aria-label={t("panels.map.vectorInspectorClose")}
          title={t("panels.map.vectorInspectorClose")}
          onClick={onClose}
          className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer transition-colors"
        >
          <X className="h-3 w-3" />
        </button>
      </div>

      <div className="flex items-center justify-between gap-2 border-b border-sp-divider/60 px-2.5 py-1 text-xs text-sp-text-secondary">
        <span className="rounded-sp-xs border border-sp-line bg-sp-hover/60 px-1.5 py-0.5 text-sp-text-secondary">
          {localizeGeometryType(feature.geometryType, t)}
        </span>
        <span className="font-mono tabular-nums text-sp-text-muted">
          {lonText}, {latText}
        </span>
      </div>

      <div className="max-h-[220px] overflow-y-auto px-2.5 py-1.5">
        {visibleEntries.length === 0 ? (
          <div className="py-2 text-xs text-sp-text-muted">
            {t("panels.map.vectorInspectorNoProperties")}
          </div>
        ) : (
          <dl className="divide-y divide-sp-divider/50">
            {visibleEntries.map(([key, value]) => {
              const formatted = formatPropertyValue(value);
              return (
                <div
                  key={key}
                  data-testid={`vector-feature-prop-${key}`}
                  className="flex items-start justify-between gap-2 py-1 text-xs"
                >
                  <dt className="max-w-[44%] shrink-0 truncate font-medium text-sp-text-secondary" title={key}>
                    {key}
                  </dt>
                  <dd
                    className="min-w-0 break-words text-right font-mono tabular-nums text-sp-text"
                    title={formatted}
                  >
                    {formatted}
                  </dd>
                </div>
              );
            })}
          </dl>
        )}
        {overflowCount > 0 && (
          <div
            data-testid="vector-feature-inspector-overflow"
            className="pt-1.5 text-xs text-sp-text-muted"
          >
            {t("panels.map.vectorInspectorMoreFields", { count: overflowCount })}
          </div>
        )}
      </div>

      {canSetAoi && onSetFeatureAsAoi && (
        <div className="border-t border-sp-divider px-2.5 py-1.5">
          <button
            type="button"
            data-testid="vector-feature-inspector-set-aoi"
            onClick={() => onSetFeatureAsAoi(feature)}
            className="inline-flex w-full items-center justify-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 text-xs font-medium text-sp-text hover:bg-sp-hover outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary cursor-pointer transition-colors"
          >
            <MapPinned className="h-3.5 w-3.5 text-sp-text-secondary" />
            <span>{t("panels.map.layerManagerSetAsAoi")}</span>
          </button>
        </div>
      )}
    </div>
  );
}
