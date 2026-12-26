import type { InsarModeQualityVerdict } from "@/shell/api/insarMintpy";

/** Select the same canonical verdict that Step 05 renders, in display order. */
export function selectCanonicalInsarModeQuality(
  ...sources: Array<InsarModeQualityVerdict | null | undefined>
): InsarModeQualityVerdict | null {
  return sources.find((source) => source != null) ?? null;
}
