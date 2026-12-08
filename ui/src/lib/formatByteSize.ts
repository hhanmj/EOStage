/** Decimal SI sizes shared by catalogue, preview, and download progress. */
export function formatByteSize(value: number | null | undefined, unknownLabel = "—"): string {
  if (value == null || !Number.isFinite(value) || value < 0) return unknownLabel;
  if (value >= 1_000_000_000) return `${(value / 1_000_000_000).toFixed(1)} GB`;
  if (value >= 1_000_000) return `${Number((value / 1_000_000).toFixed(1))} MB`;
  if (value >= 1_000) return `${Number((value / 1_000).toFixed(1))} KB`;
  return `${Math.round(value)} B`;
}

/** Binary IEC-style labels retained for result rows and checked totals. */
export function formatBinaryByteSize(value: number | null | undefined, unknownLabel = "—"): string {
  if (value == null || !Number.isFinite(value) || value < 0) return unknownLabel;
  if (value === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const index = Math.min(Math.floor(Math.log(value) / Math.log(1024)), units.length - 1);
  const amount = value / 1024 ** index;
  return `${amount.toFixed(index === 0 ? 0 : 1)} ${units[index]}`;
}
