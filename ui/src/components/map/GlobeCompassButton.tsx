import type { RefObject } from "react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";

export interface GlobeCompassButtonProps {
  needleRef?: RefObject<SVGSVGElement | null>;
  initialBearing?: number;
  onResetNorth: () => void;
  testId?: string;
  className?: string;
  buttonClassName?: string;
}

/**
 * Shared 3D compass reset button used by WorkbenchMap (Map Workbench + Agent Split Map)
 * and AoiDrawMap. Uses dual-theme CSS variables meeting WCAG 1.4.11 (>= 3:1) contrast
 * on both Light and Dark surfaces.
 */
export function GlobeCompassButton({
  needleRef,
  initialBearing = 0,
  onResetNorth,
  testId = "camera-dock-compass",
  className,
  buttonClassName,
}: GlobeCompassButtonProps) {
  const { t } = useI18n();
  const label = t("panels.map.resetNorth");
  return (
    <div
      className={cn(
        "flex items-center justify-center rounded-full border border-sp-line bg-sp-surface p-0.5 shadow-overlay",
        className,
      )}
    >
      <button
        type="button"
        data-testid={testId}
        title={label}
        aria-label={label}
        onClick={onResetNorth}
        className={cn(
          "flex h-8 w-8 select-none items-center justify-center rounded-full bg-sp-surface text-sp-text-secondary transition-colors hover:bg-sp-surface-muted hover:text-sp-text active:bg-sp-surface active:text-sp-text-secondary focus:bg-sp-surface focus-visible:bg-sp-surface focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sp-accent/40 cursor-pointer",
          buttonClassName,
        )}
      >
        <svg
          ref={needleRef}
          viewBox="0 0 24 24"
          className="pointer-events-none h-[18px] w-[18px]"
          style={{ transform: `rotate(${-initialBearing}deg)` }}
          aria-hidden="true"
        >
          <path
            d="M12 2.75 15.25 12 12 10.25 8.75 12Z"
            fill="var(--sp-compass-north)"
            style={{ fill: "var(--sp-compass-north)", fillOpacity: 1, stroke: "none" }}
          />
          <path
            d="M12 21.25 8.75 12 12 13.75 15.25 12Z"
            fill="var(--sp-compass-south)"
            style={{ fill: "var(--sp-compass-south)", fillOpacity: 1, stroke: "none" }}
          />
          <circle
            cx="12"
            cy="12"
            r="1.4"
            fill="var(--sp-compass-pivot)"
            style={{ fill: "var(--sp-compass-pivot)", fillOpacity: 1, stroke: "none" }}
          />
        </svg>
      </button>
    </div>
  );
}
