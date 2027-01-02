import { useEffect, useRef, useState } from "react";
import { AlertCircle, Anchor, RotateCcw } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  computeAsymmetricZeroPct,
  isValidAsymmetricRange,
  type InsarStretchMode,
  type InsarStretchSpec,
} from "@/lib/insarMintpyPlot";

export const SYMMETRIC_STRETCH_PRESETS = [10, 25, 50, 100] as const;

export interface StretchRangeControlProps {
  value: InsarStretchSpec;
  autoVabs?: number | null;
  unit?: string;
  zeroAnchored?: boolean;
  onChange: (next: InsarStretchSpec) => void;
  disabled?: boolean;
  compactInline?: boolean;
  testIdPrefix?: string;
  className?: string;
}

function formatInputNum(n: number | null | undefined, fallback: string): string {
  if (typeof n !== "number" || !Number.isFinite(n)) return fallback;
  return String(Number(n.toFixed(2)));
}

function parseStrictFiniteNumber(raw: string): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const num = Number(trimmed);
  return Number.isFinite(num) ? num : null;
}

export function StretchRangeControl({
  value,
  autoVabs = null,
  unit = "mm/yr",
  zeroAnchored = true,
  onChange,
  disabled = false,
  compactInline = false,
  testIdPrefix = "stretch-range",
  className,
}: StretchRangeControlProps) {
  const { t } = useI18n();
  const seedAbs =
    typeof value.vabs === "number" && Number.isFinite(value.vabs) && value.vabs > 0
      ? value.vabs
      : typeof autoVabs === "number" && Number.isFinite(autoVabs) && autoVabs > 0
        ? autoVabs
        : 25;

  const [vabsDraft, setVabsDraft] = useState<string>(() => formatInputNum(seedAbs, "25"));
  const [vminDraft, setVminDraft] = useState<string>(() =>
    formatInputNum(value.vmin ?? -seedAbs, String(-seedAbs)),
  );
  const [vmaxDraft, setVmaxDraft] = useState<string>(() =>
    formatInputNum(value.vmax ?? seedAbs, String(seedAbs)),
  );
  const [validationError, setValidationError] = useState<string | null>(null);
  const requestedModeRef = useRef<InsarStretchMode>(value.mode);

  useEffect(() => {
    requestedModeRef.current = value.mode;
  }, [value.mode]);

  useEffect(() => {
    if (value.mode === "symmetric" && typeof value.vabs === "number" && value.vabs > 0) {
      setVabsDraft(formatInputNum(value.vabs, "25"));
      setValidationError(null);
    } else if (value.mode === "asymmetric") {
      if (typeof value.vmin === "number" && Number.isFinite(value.vmin)) {
        setVminDraft(formatInputNum(value.vmin, String(-seedAbs)));
      }
      if (typeof value.vmax === "number" && Number.isFinite(value.vmax)) {
        setVmaxDraft(formatInputNum(value.vmax, String(seedAbs)));
      }
      if (
        typeof value.vmin === "number" &&
        typeof value.vmax === "number" &&
        value.vmin >= value.vmax
      ) {
        setValidationError(t("panels.insarWorkbench.stretchInvalidRangeError"));
      } else {
        setValidationError(null);
      }
    } else {
      setValidationError(null);
    }
  }, [value.mode, value.vabs, value.vmin, value.vmax, seedAbs, t]);

  const parsedVmin = parseStrictFiniteNumber(vminDraft);
  const parsedVmax = parseStrictFiniteNumber(vmaxDraft);
  const draftAsymValid =
    parsedVmin !== null &&
    parsedVmax !== null &&
    isValidAsymmetricRange(parsedVmin, parsedVmax);
  const draftZeroPct = draftAsymValid
    ? computeAsymmetricZeroPct(parsedVmin, parsedVmax)
    : null;

  const handleModeSwitch = (mode: InsarStretchMode) => {
    if (disabled) return;
    if (mode === value.mode && mode === requestedModeRef.current) return;
    requestedModeRef.current = mode;
    setValidationError(null);
    if (mode === "auto") {
      onChange({ mode: "auto", vabs: null, vmin: null, vmax: null });
      return;
    }
    if (mode === "symmetric") {
      const candidate = parseStrictFiniteNumber(vabsDraft);
      const vabs =
        candidate !== null && candidate > 0 ? candidate : Math.max(2, seedAbs);
      setVabsDraft(formatInputNum(vabs, "25"));
      onChange({ mode: "symmetric", vabs, vmin: -vabs, vmax: vabs });
      return;
    }
    const lo =
      typeof value.vmin === "number" && Number.isFinite(value.vmin) ? value.vmin : -seedAbs;
    const hi =
      typeof value.vmax === "number" && Number.isFinite(value.vmax) ? value.vmax : seedAbs;
    const safeLo = lo < hi ? lo : -seedAbs;
    const safeHi = lo < hi ? hi : seedAbs;
    setVminDraft(formatInputNum(safeLo, String(-seedAbs)));
    setVmaxDraft(formatInputNum(safeHi, String(seedAbs)));
    onChange({ mode: "asymmetric", vabs: Math.max(Math.abs(safeLo), Math.abs(safeHi)), vmin: safeLo, vmax: safeHi });
  };

  const applySymmetricValue = (raw: string) => {
    const parsed = parseStrictFiniteNumber(raw);
    if (parsed === null || parsed <= 0) {
      setValidationError(t("panels.insarWorkbench.stretchInvalidRangeError"));
      return;
    }
    setValidationError(null);
    setVabsDraft(formatInputNum(parsed, "25"));
    onChange({ mode: "symmetric", vabs: parsed, vmin: -parsed, vmax: parsed });
  };

  const applyAsymmetricValues = (loStr: string, hiStr: string) => {
    const lo = parseStrictFiniteNumber(loStr);
    const hi = parseStrictFiniteNumber(hiStr);
    if (lo === null || hi === null || !isValidAsymmetricRange(lo, hi)) {
      setValidationError(t("panels.insarWorkbench.stretchInvalidRangeError"));
      return;
    }
    setValidationError(null);
    onChange({
      mode: "asymmetric",
      vabs: Math.max(Math.abs(lo), Math.abs(hi)),
      vmin: lo,
      vmax: hi,
    });
  };

  const handleResetAuto = () => {
    if (disabled) return;
    requestedModeRef.current = "auto";
    setValidationError(null);
    onChange({ mode: "auto", vabs: null, vmin: null, vmax: null });
  };

  const modes: ReadonlyArray<readonly [InsarStretchMode, string]> = [
    ["auto", t("panels.insarWorkbench.stretchAuto")],
    ["symmetric", t("panels.insarWorkbench.stretchSymmetric")],
    ["asymmetric", t("panels.insarWorkbench.stretchAsymmetric")],
  ];

  return (
    <div
      data-testid={`${testIdPrefix}-control`}
      data-mode={value.mode}
      className={cn(
        compactInline ? "flex flex-wrap items-center gap-2 text-xs" : "space-y-1.5 text-xs",
        className,
      )}
    >
      <div className="flex flex-wrap items-center justify-between gap-1.5">
        <div
          role="tablist"
          aria-label={t("panels.insarWorkbench.scaleRangeLabel")}
          className="inline-flex items-center rounded-sp-sm border border-sp-line bg-sp-surface p-0.5 gap-0.5"
        >
          {modes.map(([mode, label]) => {
            const active = value.mode === mode;
            return (
              <button
                key={mode}
                type="button"
                role="tab"
                disabled={disabled}
                aria-selected={active}
                data-active={active}
                data-testid={`${testIdPrefix}-mode-${mode}`}
                onClick={() => handleModeSwitch(mode)}
                className={cn(
                  "h-6 rounded-sp-sm px-2 whitespace-nowrap cursor-pointer transition-colors disabled:opacity-45",
                  active
                    ? "bg-sp-card font-medium text-sp-text border border-sp-line"
                    : "text-sp-text-muted hover:text-sp-text",
                )}
              >
                {label}
              </button>
            );
          })}
        </div>

        {value.mode !== "auto" && (
          <button
            type="button"
            disabled={disabled}
            data-testid={`${testIdPrefix}-reset-btn`}
            onClick={handleResetAuto}
            title={t("panels.insarWorkbench.stretchResetAuto")}
            aria-label={t("panels.insarWorkbench.stretchResetAuto")}
            className="inline-flex items-center gap-1 h-6 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 text-xs text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover cursor-pointer whitespace-nowrap disabled:opacity-45"
          >
            <RotateCcw className="h-3 w-3 shrink-0" strokeWidth={1.75} />
            <span>{t("panels.insarWorkbench.stretchResetLabel")}</span>
          </button>
        )}
      </div>

      {value.mode === "auto" && autoVabs != null && Number.isFinite(autoVabs) && autoVabs > 0 && (
        <div
          data-testid={`${testIdPrefix}-auto-hint`}
          className="text-xs font-mono tabular-nums text-sp-text-muted whitespace-nowrap"
        >
          {t("panels.insarWorkbench.stretchAutoHint", {
            vabs: formatInputNum(autoVabs, "20"),
            unit,
          })}
        </div>
      )}

      {value.mode === "symmetric" && (
        <div className="flex flex-wrap items-center gap-1.5">
          <div
            role="group"
            aria-label={t("panels.insarWorkbench.stretchPresetsLabel")}
            className="inline-flex items-center gap-1"
          >
            {SYMMETRIC_STRETCH_PRESETS.map((preset) => {
              const active =
                typeof value.vabs === "number" && Math.abs(value.vabs - preset) < 1e-6;
              return (
                <button
                  key={preset}
                  type="button"
                  disabled={disabled}
                  aria-pressed={active}
                  data-testid={`${testIdPrefix}-preset-${preset}`}
                  onClick={() => applySymmetricValue(String(preset))}
                  className={cn(
                    "h-6 rounded-sp-sm border px-1.5 font-mono text-xs tabular-nums cursor-pointer whitespace-nowrap transition-colors disabled:opacity-45",
                    active
                      ? "border-sp-accent bg-sp-accent/10 text-sp-accent font-medium"
                      : "border-sp-line bg-sp-surface text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover",
                  )}
                >
                  ±{preset}
                </button>
              );
            })}
          </div>
          <label className="inline-flex items-center gap-1 text-xs text-sp-text-secondary">
            <span>±</span>
            <input
              type="number"
              min="0.1"
              step="any"
              disabled={disabled}
              aria-label={t("panels.insarWorkbench.stretchVabsLabel")}
              data-testid={`${testIdPrefix}-vabs-input`}
              value={vabsDraft}
              onChange={(e) => {
                const next = e.target.value;
                setVabsDraft(next);
                const parsed = parseStrictFiniteNumber(next);
                if (parsed === null) {
                  setValidationError(null);
                  return;
                }
                if (parsed > 0) {
                  setValidationError(null);
                  onChange({ mode: "symmetric", vabs: parsed, vmin: -parsed, vmax: parsed });
                } else {
                  setValidationError(t("panels.insarWorkbench.stretchInvalidRangeError"));
                }
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  applySymmetricValue(vabsDraft);
                }
              }}
              className="h-6 w-16 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 font-mono text-xs text-sp-text tabular-nums dark:[color-scheme:dark] [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none focus:outline-none focus:ring-1 focus:ring-sp-accent"
            />
            <span className="text-sp-text-muted">{unit}</span>
          </label>
        </div>
      )}

      {value.mode === "asymmetric" && (
        <div className="space-y-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <label className="inline-flex items-center gap-1 text-xs text-sp-text-secondary">
              <span>{t("panels.insarWorkbench.stretchVminLabel")}</span>
              <input
                type="number"
                step="any"
                disabled={disabled}
                aria-label={t("panels.insarWorkbench.stretchVminLabel")}
                data-testid={`${testIdPrefix}-vmin-input`}
                value={vminDraft}
                onChange={(e) => {
                  const next = e.target.value;
                  setVminDraft(next);
                  const lo = parseStrictFiniteNumber(next);
                  const hi = parseStrictFiniteNumber(vmaxDraft);
                  if (lo === null || hi === null) {
                    setValidationError(null);
                    return;
                  }
                  if (isValidAsymmetricRange(lo, hi)) {
                    setValidationError(null);
                    onChange({
                      mode: "asymmetric",
                      vabs: Math.max(Math.abs(lo), Math.abs(hi)),
                      vmin: lo,
                      vmax: hi,
                    });
                  } else {
                    setValidationError(t("panels.insarWorkbench.stretchInvalidRangeError"));
                  }
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    applyAsymmetricValues(vminDraft, vmaxDraft);
                  }
                }}
                className="h-6 w-16 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 font-mono text-xs text-sp-text tabular-nums dark:[color-scheme:dark] [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none focus:outline-none focus:ring-1 focus:ring-sp-accent"
              />
            </label>
            <label className="inline-flex items-center gap-1 text-xs text-sp-text-secondary">
              <span>{t("panels.insarWorkbench.stretchVmaxLabel")}</span>
              <input
                type="number"
                step="any"
                disabled={disabled}
                aria-label={t("panels.insarWorkbench.stretchVmaxLabel")}
                data-testid={`${testIdPrefix}-vmax-input`}
                value={vmaxDraft}
                onChange={(e) => {
                  const next = e.target.value;
                  setVmaxDraft(next);
                  const lo = parseStrictFiniteNumber(vminDraft);
                  const hi = parseStrictFiniteNumber(next);
                  if (lo === null || hi === null) {
                    setValidationError(null);
                    return;
                  }
                  if (isValidAsymmetricRange(lo, hi)) {
                    setValidationError(null);
                    onChange({
                      mode: "asymmetric",
                      vabs: Math.max(Math.abs(lo), Math.abs(hi)),
                      vmin: lo,
                      vmax: hi,
                    });
                  } else {
                    setValidationError(t("panels.insarWorkbench.stretchInvalidRangeError"));
                  }
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    applyAsymmetricValues(vminDraft, vmaxDraft);
                  }
                }}
                className="h-6 w-16 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 font-mono text-xs text-sp-text tabular-nums dark:[color-scheme:dark] [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none focus:outline-none focus:ring-1 focus:ring-sp-accent"
              />
            </label>
            <span className="text-xs text-sp-text-muted">{unit}</span>

            {zeroAnchored && draftZeroPct !== null && (
              <span
                data-testid={`${testIdPrefix}-zero-badge`}
                title={t("panels.insarWorkbench.colorbarZeroAnchorTooltip")}
                className="inline-flex items-center gap-0.5 rounded-sp-sm border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs font-medium text-sp-text-secondary whitespace-nowrap"
              >
                <Anchor className="h-2.5 w-2.5 shrink-0 text-sp-accent" strokeWidth={1.75} />
                <span>{t("panels.insarWorkbench.stretchZeroAnchoredBadge")}</span>
              </span>
            )}
          </div>

          {!validationError && zeroAnchored && draftAsymValid && draftZeroPct === null && (
            <div
              data-testid={`${testIdPrefix}-nonzero-hint`}
              className="flex items-center gap-1 text-xs text-sp-warning-text"
            >
              <AlertCircle className="h-3 w-3 shrink-0" strokeWidth={1.75} />
              <span>{t("panels.insarWorkbench.stretchNonZeroRangeHint")}</span>
            </div>
          )}
        </div>
      )}

      {validationError && (
        <div
          role="alert"
          data-testid={`${testIdPrefix}-error`}
          className="flex items-center gap-1 text-xs text-sp-danger-text"
        >
          <AlertCircle className="h-3 w-3 shrink-0" strokeWidth={1.75} />
          <span>{validationError}</span>
        </div>
      )}
    </div>
  );
}
