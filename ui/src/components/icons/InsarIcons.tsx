import type { SVGProps } from "react";

export interface InsarIconProps extends SVGProps<SVGSVGElement> {
  size?: number | string;
}

function baseProps(props: InsarIconProps) {
  const { size, strokeWidth = 1.75, ...rest } = props;
  return {
    xmlns: "http://www.w3.org/2000/svg",
    width: size ?? "1em",
    height: size ?? "1em",
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    strokeWidth,
    strokeLinecap: "round" as const,
    strokeLinejoin: "round" as const,
    "aria-hidden": true,
    ...rest,
  };
}

/** 1A — Rounded square with asymmetric interferometric fringes. */
export function InsarFringesIcon(props: InsarIconProps) {
  return (
    <svg {...baseProps(props)}>
      <rect x="3" y="3" width="18" height="18" rx="4" />
      <path d="M7.5 14.2c-.8-2.8 1.2-6.5 4.4-7.1 2.9-.5 5.2 1.6 4.7 4.5-.5 2.8-3.2 5.4-6.1 5.1-1.5-.2-2.6-1.1-3-2.5Z" />
      <path d="M10.4 12.9c-.4-1.3.6-2.9 2.1-3.1 1.3-.2 2.2.8 1.9 2-.3 1.2-1.5 2.3-2.7 2.1-.6-.1-1.1-.4-1.3-1Z" />
    </svg>
  );
}

/** S1 — Isometric interferogram stack with subtle phase wave. */
export function InsarStackIcon(props: InsarIconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="M4 8.5 12 4.5l8 4-8 4-8-4Z" />
      <path d="M8.5 8.5c1.2-.8 2.3.8 3.5 0s2.3.8 3.5 0" />
      <path d="M4 13.5 12 17.5l8-4" />
      <path d="M4 17.5 12 21.5l8-4" />
    </svg>
  );
}

/** S2 — Folded map with outward raster projection arrow. */
export function MapOverlayPushIcon(props: InsarIconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="M3 16.5 9 19.5l6-3 6 3V9.5l-2-1" />
      <path d="M3 16.5V7.5l6 3 3-1.5" />
      <path d="M14 4h6v6" />
      <path d="M20 4 12 12" />
    </svg>
  );
}

/** S3a — Geodetic benchmark triangle, hollow center for temporary ref point. */
export function GeodeticRefTempIcon(props: InsarIconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="M12 4.5 20 19H4L12 4.5Z" />
      <circle cx="12" cy="14" r="1.4" />
    </svg>
  );
}

/** S3b — Geodetic benchmark triangle, filled center + anchor ticks for full-map ref point. */
export function GeodeticRefLockIcon(props: InsarIconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="M12 4.5 20 19H4L12 4.5Z" />
      <circle cx="12" cy="14" r="1.8" fill="currentColor" />
      <path d="M12 2v2.5M2 19h2M20 19h2" />
    </svg>
  );
}

/** S4 — Displacement time-series curve with epoch dots. */
export function VelocitySeriesIcon(props: InsarIconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="M3 4v15a1 1 0 0 0 1 1h17" />
      <path d="M6.5 9.5 10.5 12l4-1.5 5 5" />
      <circle cx="6.5" cy="9.5" r="1.2" fill="currentColor" stroke="none" />
      <circle cx="14.5" cy="10.5" r="1.2" fill="currentColor" stroke="none" />
      <circle cx="19.5" cy="15.5" r="1.2" fill="currentColor" stroke="none" />
    </svg>
  );
}

/** S5 — Dashed atmospheric/phase error wave flattened into verified baseline. */
export function PhaseCorrectIcon(props: InsarIconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="M3 8c2.2-2.5 4.8-2.5 7 0s4.8 2.5 7 0 2.5-1.2 4-.5" strokeDasharray="2.5 2.5" />
      <path d="M3 15.5h12" />
      <path d="m17 13.5 2 2 3-3.5" />
    </svg>
  );
}
