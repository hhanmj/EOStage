import { translate, type Locale } from "../i18n/index.ts";

export type SatelliteOperationalStatus = "operational" | "retired" | "unknown";

export interface SatellitePlatformStatus {
  /** Canonical mission operations / archive coverage period (YYYY-MM). */
  period: string;
  status: SatelliteOperationalStatus;
  statusLabel: string;
}

/**
 * Mission-status reference for every multi-platform selector in the workbench.
 * Individual mission dates and operational status are maintained here from ESA
 * Copernicus and USGS Landsat records. dataSourceCatalogRegistry.json contains
 * aggregate discovery metadata, not authoritative per-mission status dates.
 * A missing entry is rendered as unknown rather than inferred from availability.
 */
const SATELLITE_STATUS: Readonly<Record<string, Omit<SatellitePlatformStatus, "statusLabel">>> = {
  s1a: { period: "2014-04 ~ 2026-06", status: "retired" },
  s1b: { period: "2016-04 ~ 2021-12", status: "retired" },
  s1c: { period: "2024-12 ~ present", status: "operational" },
  s1d: { period: "2025-11 ~ present", status: "operational" },
  s2a: { period: "2015-06 ~ present", status: "operational" },
  s2b: { period: "2017-03 ~ present", status: "operational" },
  s2c: { period: "2025-01 ~ present", status: "operational" },
  s3a: { period: "2016-02 ~ present", status: "operational" },
  s3b: { period: "2018-04 ~ present", status: "operational" },
  landsat4: { period: "1982-07 ~ 1985-06", status: "retired" },
  landsat5: { period: "1984-03 ~ 2013-06", status: "retired" },
  landsat7: { period: "1999-04 ~ 2025-05", status: "retired" },
  landsat8: { period: "2013-02 ~ present", status: "operational" },
  landsat9: { period: "2021-09 ~ present", status: "operational" },
};

function platformKey(platform: string): string {
  const compact = platform.trim().toLowerCase().replace(/[^a-z0-9]/g, "");
  const normalized = compact.replace(/^sentinel([123])/, "s$1");
  const landsat = /^landsat([45789])/.exec(normalized);
  if (landsat) return `landsat${landsat[1]}`;
  return normalized;
}

export function satellitePlatformStatus(
  platform: string,
  locale: Locale,
): SatellitePlatformStatus {
  const entry = SATELLITE_STATUS[platformKey(platform)];
  if (!entry) {
    return {
      period: "—",
      status: "unknown",
      statusLabel: translate(locale, "mapWorkbench.conditions.satelliteStatusUnknown"),
    };
  }
  return {
    ...entry,
    period: entry.period.replace("present", translate(locale, "mapWorkbench.conditions.satelliteStatusPresent")),
    statusLabel: translate(
      locale,
      entry.status === "operational"
        ? "mapWorkbench.conditions.satelliteStatusOperational"
        : "mapWorkbench.conditions.satelliteStatusRetired",
    ),
  };
}
