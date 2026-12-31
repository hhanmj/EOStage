import React, { useEffect, useMemo, useState } from "react";
import { ChevronDown, ChevronRight, Cpu, Layers } from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { SpSelect } from "@/components/ui/SpSelect";
import {
  computeTiledUnwrapWorkerCount,
  NISAR_GSLC_RAM_BUDGET_PRESETS_MB,
  NISAR_GSLC_STREAMING_DEFAULTS,
  NISAR_GSLC_UNWRAPPER_BACKENDS,
  type NisarGslcStreamingOptions,
  type NisarGslcUnwrapperBackend,
} from "@/lib/nisarGslcClient";

export interface NisarGslcStreamingControlsProps {
  streamingMode?: boolean;
  ramBudgetMb?: number;
  tileSize?: number;
  tileOverlap?: number;
  unwrapperBackend?: NisarGslcUnwrapperBackend;
  disabled?: boolean;
  defaultExpanded?: boolean;
  onChange: (patch: Partial<NisarGslcStreamingOptions>) => void;
}

const MIN_TILE_SIZE = 512;
const MAX_TILE_SIZE = 4096;
const MIN_TILE_OVERLAP = 16;

export const NisarGslcStreamingControls: React.FC<NisarGslcStreamingControlsProps> = ({
  streamingMode = NISAR_GSLC_STREAMING_DEFAULTS.streaming_mode,
  ramBudgetMb = NISAR_GSLC_STREAMING_DEFAULTS.ram_budget_mb,
  tileSize = NISAR_GSLC_STREAMING_DEFAULTS.tile_size,
  tileOverlap = NISAR_GSLC_STREAMING_DEFAULTS.tile_overlap,
  unwrapperBackend = NISAR_GSLC_STREAMING_DEFAULTS.unwrapper_backend,
  disabled = false,
  defaultExpanded = false,
  onChange,
}) => {
  const { t } = useI18n();
  const [expanded, setExpanded] = useState(defaultExpanded);
  const [tileSizeDraft, setTileSizeDraft] = useState(String(tileSize));
  const [tileOverlapDraft, setTileOverlapDraft] = useState(String(tileOverlap));

  useEffect(() => {
    setTileSizeDraft(String(tileSize));
  }, [tileSize]);

  useEffect(() => {
    setTileOverlapDraft(String(tileOverlap));
  }, [tileOverlap]);

  const workerCount = useMemo(
    () => computeTiledUnwrapWorkerCount(ramBudgetMb),
    [ramBudgetMb],
  );

  const maxOverlap = Math.max(MIN_TILE_OVERLAP, Math.floor((tileSize - 1) / 2));
  const overlapTooLarge = tileOverlap * 2 >= tileSize;

  const handleTileSizeChange = (raw: string) => {
    setTileSizeDraft(raw);
    if (!/^\d+$/.test(raw.trim())) return;
    const parsed = Number.parseInt(raw.trim(), 10);
    if (Number.isInteger(parsed) && parsed >= MIN_TILE_SIZE && parsed <= MAX_TILE_SIZE) {
      onChange({ tile_size: parsed });
    }
  };

  const handleTileSizeBlur = () => {
    const trimmed = tileSizeDraft.trim();
    if (!trimmed || !/^\d+$/.test(trimmed)) {
      setTileSizeDraft(String(tileSize));
      return;
    }
    const parsed = Number.parseInt(trimmed, 10);
    const clamped = Math.max(MIN_TILE_SIZE, Math.min(MAX_TILE_SIZE, parsed));
    setTileSizeDraft(String(clamped));
    if (clamped !== tileSize) {
      onChange({ tile_size: clamped });
    }
  };

  const handleTileOverlapChange = (raw: string) => {
    setTileOverlapDraft(raw);
    if (!/^\d+$/.test(raw.trim())) return;
    const parsed = Number.parseInt(raw.trim(), 10);
    if (Number.isInteger(parsed) && parsed >= MIN_TILE_OVERLAP && parsed <= maxOverlap) {
      onChange({ tile_overlap: parsed });
    }
  };

  const handleTileOverlapBlur = () => {
    const trimmed = tileOverlapDraft.trim();
    if (!trimmed || !/^\d+$/.test(trimmed)) {
      setTileOverlapDraft(String(tileOverlap));
      return;
    }
    const parsed = Number.parseInt(trimmed, 10);
    const clamped = Math.max(MIN_TILE_OVERLAP, Math.min(maxOverlap, parsed));
    setTileOverlapDraft(String(clamped));
    if (clamped !== tileOverlap) {
      onChange({ tile_overlap: clamped });
    }
  };

  return (
    <div
      data-testid="nisar-gslc-streaming-controls"
      className="rounded-sp-sm border border-sp-line bg-sp-card/60 text-xs"
    >
      <button
        type="button"
        data-testid="nisar-streaming-toggle-header"
        aria-expanded={expanded}
        onClick={() => setExpanded((prev) => !prev)}
        className="flex w-full items-center justify-between gap-2 px-2.5 py-2 text-left text-xs font-medium text-sp-text-secondary hover:text-sp-text cursor-pointer"
      >
        <span className="inline-flex items-center gap-1.5 min-w-0">
          {expanded ? (
            <ChevronDown className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
          ) : (
            <ChevronRight className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
          )}
          <Layers className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
          <span className="truncate">
            {t("panels.insarWorkbench.nisarStreamingTitle")}
          </span>
        </span>
        <span className="inline-flex items-center gap-1.5 shrink-0 font-mono text-sp-text-muted tabular-nums">
          <span
            data-testid="nisar-streaming-mode-pill"
            className={cn(
              "rounded-sp-sm px-1.5 py-0.5 text-xs",
              streamingMode
                ? "bg-sp-success-bg text-sp-success-text"
                : "bg-sp-surface text-sp-text-muted",
            )}
          >
            {streamingMode
              ? t("panels.insarWorkbench.nisarStreamingBadgeForced")
              : t("panels.insarWorkbench.nisarStreamingBadgeAuto")}
          </span>
          <span>{ramBudgetMb} MB</span>
        </span>
      </button>

      {expanded && (
        <div
          data-testid="nisar-streaming-panel"
          className="space-y-3 border-t border-sp-divider px-2.5 py-2.5"
        >
          {/* Streaming / Chunked Mode Toggle */}
          <div className="space-y-1">
            <label className="flex items-center gap-2 text-xs text-sp-text cursor-pointer select-none">
              <input
                type="checkbox"
                data-testid="nisar-streaming-mode-checkbox"
                disabled={disabled}
                checked={streamingMode}
                onChange={(e) => onChange({ streaming_mode: e.target.checked })}
                className="h-3.5 w-3.5 accent-[var(--sp-accent-fill)] disabled:cursor-not-allowed"
              />
              <span className="font-medium">
                {t("panels.insarWorkbench.nisarStreamingModeLabel")}
              </span>
            </label>
            <p className="pl-5 text-xs text-sp-text-muted leading-relaxed">
              {t("panels.insarWorkbench.nisarStreamingModeHint")}
            </p>
          </div>

          {/* RAM Budget Presets + Safe O(1) Guidance */}
          <div className="space-y-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs font-medium text-sp-text-secondary">
                {t("panels.insarWorkbench.nisarRamBudgetLabel")}
              </span>
              <span
                data-testid="nisar-ram-worker-preview"
                className="inline-flex items-center gap-1 font-mono text-xs text-sp-text-muted tabular-nums"
              >
                <Cpu className="h-3 w-3 shrink-0" />
                {t("panels.insarWorkbench.nisarRamWorkerPreview", {
                  workers: String(workerCount),
                  mb: String(ramBudgetMb),
                })}
              </span>
            </div>
            <div
              data-testid="nisar-ram-budget-presets"
              className="grid grid-cols-4 gap-1.5"
            >
              {NISAR_GSLC_RAM_BUDGET_PRESETS_MB.map((presetMb) => {
                const active = ramBudgetMb === presetMb;
                return (
                  <button
                    key={presetMb}
                    type="button"
                    data-testid={`nisar-ram-preset-${presetMb}`}
                    disabled={disabled}
                    onClick={() => onChange({ ram_budget_mb: presetMb })}
                    className={cn(
                      "h-7 rounded-sp-sm border font-mono text-xs tabular-nums transition-colors cursor-pointer disabled:opacity-50",
                      active
                        ? "border-sp-accent bg-sp-selected text-sp-text font-semibold"
                        : "border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                    )}
                  >
                    {presetMb >= 1024 ? `${presetMb / 1024} GB` : `${presetMb} MB`}
                  </button>
                );
              })}
            </div>
            <p className="text-xs text-sp-text-muted leading-relaxed">
              {t("panels.insarWorkbench.nisarRamGuidance")}
            </p>
          </div>

          {/* Overlapped Tile-Parallel Unwrapping Backend */}
          <div className="space-y-1">
            <span className="block text-xs font-medium text-sp-text-secondary">
              {t("panels.insarWorkbench.nisarUnwrapperBackendLabel")}
            </span>
            <SpSelect
              data-testid="nisar-unwrapper-backend-select"
              value={unwrapperBackend}
              disabled={disabled}
              options={NISAR_GSLC_UNWRAPPER_BACKENDS.map((backend) => ({
                value: backend,
                label: t(
                  `panels.insarWorkbench.nisarUnwrapperBackends.${backend}` as MessageKey,
                ),
              }))}
              onChange={(val) =>
                onChange({ unwrapper_backend: val as NisarGslcUnwrapperBackend })
              }
            />
          </div>

          {/* Tile Size & Overlap */}
          <div className="grid grid-cols-2 gap-2">
            <label className="block space-y-1">
              <span className="text-xs text-sp-text-secondary">
                {t("panels.insarWorkbench.nisarTileSizeLabel")}
              </span>
              <input
                type="number"
                data-testid="nisar-tile-size-input"
                min={MIN_TILE_SIZE}
                max={MAX_TILE_SIZE}
                step={256}
                disabled={disabled}
                value={tileSizeDraft}
                onChange={(e) => handleTileSizeChange(e.target.value)}
                onBlur={handleTileSizeBlur}
                className="eo-settings-input h-7 w-full font-mono text-xs tabular-nums"
              />
            </label>

            <label className="block space-y-1">
              <span className="text-xs text-sp-text-secondary">
                {t("panels.insarWorkbench.nisarTileOverlapLabel")}
              </span>
              <input
                type="number"
                data-testid="nisar-tile-overlap-input"
                min={MIN_TILE_OVERLAP}
                max={maxOverlap}
                step={16}
                disabled={disabled}
                value={tileOverlapDraft}
                onChange={(e) => handleTileOverlapChange(e.target.value)}
                onBlur={handleTileOverlapBlur}
                className="eo-settings-input h-7 w-full font-mono text-xs tabular-nums"
              />
            </label>
          </div>

          {overlapTooLarge && (
            <p
              data-testid="nisar-tile-overlap-warning"
              className="rounded-sp-sm bg-sp-danger-bg px-2 py-1.5 text-xs text-sp-danger-text"
            >
              {t("panels.insarWorkbench.nisarTileOverlapInvalid")}
            </p>
          )}
        </div>
      )}
    </div>
  );
};
