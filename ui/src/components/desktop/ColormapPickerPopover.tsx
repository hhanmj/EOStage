import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ArrowLeftRight, Check, ChevronDown, Moon } from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  CRAMERI_CATEGORY_ORDER,
  CRAMERI_PRESET_GROUPS,
  type CrameriBaseName,
  type CrameriCategory,
  type CrameriPresetMeta,
} from "@/lib/crameriColormaps";
import {
  getColormapPolarityInfo,
  getVelocityColormapGradient,
  isReversedVelocityColormap,
  normalizeVelocityColormap,
  toggleVelocityColormapReverse,
  type InsarVelocityColormap,
} from "@/lib/insarMintpyPlot";

export interface ColormapPickerPopoverProps {
  value: InsarVelocityColormap | string | null | undefined;
  onChange: (colormap: InsarVelocityColormap) => void;
  disabled?: boolean;
  compact?: boolean;
  align?: "start" | "end";
  testIdPrefix?: string;
  className?: string;
}

const CATEGORY_LABEL_KEYS: Readonly<Record<CrameriCategory, MessageKey>> = {
  diverging: "panels.insarWorkbench.cmapGroupDiverging",
  sequential: "panels.insarWorkbench.cmapGroupSequential",
  cyclic: "panels.insarWorkbench.cmapGroupCyclic",
  multi_sequential: "panels.insarWorkbench.cmapGroupMultiSequential",
};

const PRESET_NOTE_KEYS: Readonly<Record<CrameriBaseName, MessageKey>> = {
  roma: "panels.insarWorkbench.cmapNote_roma",
  vik: "panels.insarWorkbench.cmapNote_vik_r",
  berlin: "panels.insarWorkbench.cmapNote_berlin_r",
  broc: "panels.insarWorkbench.cmapNote_broc_r",
  cork: "panels.insarWorkbench.cmapNote_cork_r",
  bam: "panels.insarWorkbench.cmapNote_bam",
  batlow: "panels.insarWorkbench.cmapNote_batlow",
  batlowW: "panels.insarWorkbench.cmapNote_batlowW",
  lajolla: "panels.insarWorkbench.cmapNote_lajolla",
  bilbao: "panels.insarWorkbench.cmapNote_bilbao",
  oslo: "panels.insarWorkbench.cmapNote_oslo",
  lipari: "panels.insarWorkbench.cmapNote_lipari",
  glasgow: "panels.insarWorkbench.cmapNote_glasgow",
  romaO: "panels.insarWorkbench.cmapNote_romaO",
  bamO: "panels.insarWorkbench.cmapNote_bamO",
  brocO: "panels.insarWorkbench.cmapNote_brocO",
  oleron: "panels.insarWorkbench.cmapNote_oleron",
  bukavu: "panels.insarWorkbench.cmapNote_bukavu",
  fes: "panels.insarWorkbench.cmapNote_fes",
};

interface PopoverPosition {
  top: number;
  left: number;
  maxHeight: number;
  placement: "bottom" | "top";
}

function computePopoverPosition(
  triggerRect: DOMRect,
  align: "start" | "end",
  panelWidth = 312,
  preferredMaxHeight = 380,
): PopoverPosition {
  const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
  const vh = typeof window !== "undefined" ? window.innerHeight : 800;
  const margin = 8;
  const gap = 6;
  const effWidth = Math.min(panelWidth, Math.max(220, vw - margin * 2));

  let left = align === "end" ? triggerRect.right - effWidth : triggerRect.left;
  left = Math.max(margin, Math.min(left, vw - effWidth - margin));

  const spaceBelow = vh - triggerRect.bottom - gap - margin;
  const spaceAbove = triggerRect.top - gap - margin;

  if (spaceBelow >= 220 || spaceBelow >= spaceAbove) {
    const maxHeight = Math.max(160, Math.min(preferredMaxHeight, spaceBelow || preferredMaxHeight));
    const top = Math.max(margin, Math.min(triggerRect.bottom + gap, vh - margin - 120));
    return { top, left, maxHeight, placement: "bottom" };
  }

  const maxHeight = Math.max(160, Math.min(preferredMaxHeight, spaceAbove || preferredMaxHeight));
  const top = Math.max(margin, triggerRect.top - gap - maxHeight);
  return { top, left, maxHeight, placement: "top" };
}

export function ColormapPickerPopover({
  value,
  onChange,
  disabled = false,
  compact = false,
  align = "start",
  testIdPrefix = "colormap-picker",
  className,
}: ColormapPickerPopoverProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState<PopoverPosition>({
    top: 48,
    left: 16,
    maxHeight: 380,
    placement: "bottom",
  });
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const panelId = useId();

  const canonical = normalizeVelocityColormap(value);
  const polarity = getColormapPolarityInfo(canonical);
  const isReversed = isReversedVelocityColormap(canonical);
  const triggerGradient = getVelocityColormapGradient(canonical);

  const updatePosition = useCallback(() => {
    const el = triggerRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    setPosition(computePopoverPosition(rect, align));
  }, [align]);

  useLayoutEffect(() => {
    if (!open) return;
    updatePosition();
  }, [open, updatePosition]);

  useEffect(() => {
    if (!open) return;
    const onResizeOrScroll = () => updatePosition();
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    const onPointerDown = (e: MouseEvent | PointerEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (triggerRef.current?.contains(target)) return;
      if (popoverRef.current?.contains(target)) return;
      setOpen(false);
    };
    window.addEventListener("resize", onResizeOrScroll);
    window.addEventListener("scroll", onResizeOrScroll, true);
    document.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => {
      window.removeEventListener("resize", onResizeOrScroll);
      window.removeEventListener("scroll", onResizeOrScroll, true);
      document.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("pointerdown", onPointerDown, true);
    };
  }, [open, updatePosition]);

  const handleSelectPreset = (preset: CrameriPresetMeta) => {
    onChange(preset.id);
    setOpen(false);
    triggerRef.current?.focus();
  };

  const handleToggleReverse = () => {
    onChange(toggleVelocityColormapReverse(canonical));
  };

  const popoverNode = open ? (
    <div
      ref={popoverRef}
      id={panelId}
      role="listbox"
      aria-label={t("panels.insarWorkbench.cmapPickerTitle")}
      data-testid={`${testIdPrefix}-popover`}
      data-placement={position.placement}
      onPointerDown={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      onWheel={(e) => e.stopPropagation()}
      style={{
        position: "fixed",
        top: `${position.top}px`,
        left: `${position.left}px`,
        maxHeight: `${position.maxHeight}px`,
        width: "min(312px, calc(100vw - 16px))",
        zIndex: 950,
      }}
      className="flex flex-col overflow-hidden rounded-sp-md border border-sp-line bg-sp-card text-sp-text shadow-lg"
    >
      <div className="flex items-center justify-between gap-2 border-b border-sp-line bg-sp-surface px-2.5 py-2 shrink-0">
        <div className="min-w-0">
          <div className="text-xs font-semibold text-sp-text truncate">
            {t("panels.insarWorkbench.cmapPickerTitle")}
          </div>
          <div className="text-xs text-sp-text-muted truncate">
            {t("panels.insarWorkbench.cmapAttribution")}
          </div>
        </div>
        <button
          type="button"
          data-testid={`${testIdPrefix}-reverse-btn`}
          aria-pressed={isReversed}
          onClick={handleToggleReverse}
          className={cn(
            "inline-flex items-center gap-1 h-6 rounded-sp-sm border px-2 text-xs whitespace-nowrap shrink-0 cursor-pointer transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-sp-text/30",
            isReversed
              ? "border-sp-text/30 bg-sp-card text-sp-text font-medium ring-1 ring-sp-line"
              : "border-sp-line bg-sp-card text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover",
          )}
        >
          <ArrowLeftRight className="h-3 w-3 shrink-0" strokeWidth={1.75} />
          <span>{t("panels.insarWorkbench.cmapReverseToggle")}</span>
        </button>
      </div>

      <div className="overflow-y-auto overscroll-contain p-1.5 space-y-2">
        {CRAMERI_CATEGORY_ORDER.map((cat) => {
          const presets = CRAMERI_PRESET_GROUPS[cat];
          return (
            <div
              key={cat}
              role="group"
              aria-label={t(CATEGORY_LABEL_KEYS[cat])}
              data-testid={`${testIdPrefix}-group-${cat}`}
              className="space-y-0.5"
            >
              <div className="px-2 py-0.5 text-xs font-semibold text-sp-text-muted tracking-wide">
                {t(CATEGORY_LABEL_KEYS[cat])}
              </div>
              {presets.map((preset) => {
                const isSelected = polarity.base === preset.base;
                const displayId = isSelected ? canonical : preset.id;
                const stripGradient = getVelocityColormapGradient(displayId);
                return (
                  <button
                    key={preset.id}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    data-testid={`${testIdPrefix}-option-${preset.id}`}
                    data-active={isSelected}
                    onClick={() => handleSelectPreset(preset)}
                    className={cn(
                      "w-full flex flex-col gap-1 rounded-sp-sm px-2 py-1.5 text-left cursor-pointer border transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-sp-text/30",
                      isSelected
                        ? "border-sp-line bg-sp-surface ring-1 ring-sp-line text-sp-text"
                        : "border-transparent bg-transparent text-sp-text hover:bg-sp-hover",
                    )}
                  >
                    <div className="flex items-center justify-between gap-2 min-w-0">
                      <div className="flex items-center gap-1.5 min-w-0">
                        <span
                          aria-hidden="true"
                          className="h-3 w-14 shrink-0 rounded-[2px] border border-sp-line/80"
                          style={{ background: stripGradient }}
                        />
                        <span className="font-mono text-xs font-medium text-sp-text truncate">
                          {displayId}
                        </span>
                        {preset.recommendedDarkMode && (
                          <span
                            data-testid={`${testIdPrefix}-dark-badge-${preset.id}`}
                            className="inline-flex items-center gap-0.5 rounded-sp-sm border border-sp-line bg-sp-card px-1 py-0 text-xs font-medium text-sp-text-secondary shrink-0 whitespace-nowrap"
                          >
                            <Moon className="h-2.5 w-2.5 shrink-0" strokeWidth={1.75} />
                            <span>{t("panels.insarWorkbench.cmapDarkModeBadge")}</span>
                          </span>
                        )}
                      </div>
                      {isSelected && (
                        <Check
                          className="h-3.5 w-3.5 shrink-0 text-sp-accent"
                          strokeWidth={2}
                        />
                      )}
                    </div>
                    <div className="text-xs text-sp-text-muted leading-snug truncate">
                      {t(PRESET_NOTE_KEYS[preset.base])}
                    </div>
                  </button>
                );
              })}
            </div>
          );
        })}
      </div>
    </div>
  ) : null;

  return (
    <div className={cn("inline-flex items-center min-w-0", className)}>
      <button
        ref={triggerRef}
        type="button"
        disabled={disabled}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        aria-label={`${t("panels.insarWorkbench.colormapLabel")}: ${canonical}`}
        data-testid={`${testIdPrefix}-trigger`}
        data-colormap={canonical}
        onClick={(e) => {
          e.stopPropagation();
          if (disabled) return;
          setOpen((prev) => !prev);
        }}
        className={cn(
          "inline-flex items-center gap-1.5 rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text hover:bg-sp-hover cursor-pointer transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-sp-text/30 disabled:opacity-45 disabled:cursor-not-allowed max-w-full",
          compact ? "h-6 px-1.5 text-xs" : "h-7 px-2 text-xs",
        )}
      >
        <span
          aria-hidden="true"
          data-testid={`${testIdPrefix}-swatch`}
          className="h-2.5 w-10 shrink-0 rounded-[2px] border border-sp-line/80"
          style={{ background: triggerGradient }}
        />
        <span className="font-mono font-medium truncate">{canonical}</span>
        {isReversed && (
          <span
            data-testid={`${testIdPrefix}-reversed-indicator`}
            className="inline-flex items-center rounded-[3px] border border-sp-line bg-sp-card px-1 text-xs font-mono text-sp-text-secondary shrink-0"
            title={t("panels.insarWorkbench.cmapReverseActive")}
          >
            _r
          </span>
        )}
        {polarity.recommendedDarkMode && (
          <Moon
            className="h-3 w-3 shrink-0 text-sp-text-muted"
            strokeWidth={1.75}
            aria-label={t("panels.insarWorkbench.cmapDarkModeBadge")}
          />
        )}
        <ChevronDown
          className={cn(
            "h-3 w-3 shrink-0 text-sp-text-muted transition-transform",
            open && "rotate-180",
          )}
          strokeWidth={1.75}
        />
      </button>
      {typeof document !== "undefined" && popoverNode
        ? createPortal(popoverNode, document.body)
        : popoverNode}
    </div>
  );
}
