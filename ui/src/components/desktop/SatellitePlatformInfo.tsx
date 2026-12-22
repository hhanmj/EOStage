import React, { useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Info } from "lucide-react";
import { useI18n, type Locale } from "@/i18n";
import { satellitePlatformStatus } from "@/lib/satellitePlatformStatus";

const VIEWPORT_MARGIN = 12;
const ANCHOR_GAP = 8;
const TOOLTIP_WIDTH = 320;

export function SatellitePlatformInfo({
  platforms,
  locale,
}: {
  platforms: readonly string[];
  locale: Locale;
}) {
  const { t } = useI18n();
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const tooltipRef = useRef<HTMLDivElement | null>(null);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const [coords, setCoords] = useState<{ top: number; left: number } | null>(null);
  const tooltipId = useId();
  const open = hovered || focused;
  const rows = useMemo(
    () => platforms.map((platform) => ({ platform, ...satellitePlatformStatus(platform, locale) })),
    [platforms, locale],
  );

  useLayoutEffect(() => {
    if (!open || typeof document === "undefined") return;
    const updatePosition = () => {
      const anchor = triggerRef.current;
      if (!anchor) return;
      const rect = anchor.getBoundingClientRect();
      const viewportWidth = window.innerWidth || 1280;
      const viewportHeight = window.innerHeight || 800;
      const width = Math.min(TOOLTIP_WIDTH, viewportWidth - VIEWPORT_MARGIN * 2);
      const height = tooltipRef.current?.offsetHeight || 220;
      const left = Math.max(
        VIEWPORT_MARGIN,
        Math.min(rect.left, viewportWidth - width - VIEWPORT_MARGIN),
      );
      const below = rect.bottom + ANCHOR_GAP;
      const above = rect.top - ANCHOR_GAP - height;
      const top = below + height > viewportHeight - VIEWPORT_MARGIN && above >= VIEWPORT_MARGIN
        ? above
        : Math.max(VIEWPORT_MARGIN, Math.min(below, viewportHeight - height - VIEWPORT_MARGIN));
      setCoords({ top, left });
    };
    updatePosition();
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", updatePosition, true);
    return () => {
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", updatePosition, true);
    };
  }, [open, rows.length]);

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        aria-label={t("mapWorkbench.conditions.satelliteStatusAria")}
        aria-describedby={open ? tooltipId : undefined}
        data-testid="satellite-platform-info-trigger"
        onMouseEnter={() => setHovered(true)}
        onMouseLeave={() => setHovered(false)}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.preventDefault();
            setHovered(false);
            setFocused(false);
          }
        }}
        className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-sp-text-muted hover:bg-sp-hover hover:text-sp-text focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-sp-accent-fill"
      >
        <Info className="h-3.5 w-3.5" aria-hidden="true" />
      </button>
      {open && typeof document !== "undefined" && createPortal(
        <div
          ref={tooltipRef}
          id={tooltipId}
          role="tooltip"
          data-testid="satellite-platform-info-tooltip"
          style={{ top: coords?.top ?? 0, left: coords?.left ?? 0, width: Math.min(TOOLTIP_WIDTH, window.innerWidth - VIEWPORT_MARGIN * 2) }}
          className="pointer-events-none fixed z-[1000] rounded-sp-md border border-sp-line bg-sp-surface p-3 text-sp-text shadow-overlay"
        >
          <p className="mb-2 text-xs font-semibold">{t("mapWorkbench.conditions.satelliteStatusTitle")}</p>
          <ul className="space-y-1.5">
            {rows.map((row) => (
              <li key={row.platform} className="grid grid-cols-[5.5rem_1fr] gap-x-2 text-xs leading-snug">
                <span className="font-mono font-medium">{row.platform}</span>
                <span className="min-w-0">
                  <span className="block tabular-nums text-sp-text-secondary">{row.period}</span>
                  <span className={row.status === "operational" ? "text-sp-text-secondary" : "text-sp-warning-text"}>
                    {row.statusLabel}
                  </span>
                </span>
              </li>
            ))}
          </ul>
        </div>,
        document.body,
      )}
    </>
  );
}
