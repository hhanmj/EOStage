let cachedUnixStandaloneDemRoot: string | null = null;

export function rememberUnixStandaloneDemBaseDir(
  rawPath: string | null | undefined,
  stripTrailingCache = false,
): void {
  if (typeof rawPath !== "string") return;
  const trimmed = rawPath.trim().replace(/\/+$/, "");
  if (!trimmed.startsWith("/") || trimmed === "/") return;
  const base =
    stripTrailingCache && trimmed.endsWith("/cache")
      ? trimmed.slice(0, -"/cache".length)
      : trimmed;
  if (!base.startsWith("/") || base === "/") return;
  cachedUnixStandaloneDemRoot = `${base}/standalone-dem`;
}

export function getCachedUnixStandaloneDemRoot(): string | null {
  return cachedUnixStandaloneDemRoot;
}

export function resetCachedUnixStandaloneDemRootForTest(): void {
  cachedUnixStandaloneDemRoot = null;
}

export function resolveStandaloneDemOutputRoot(
  outputDir: string,
  isWindows: boolean,
  unixBaseRoot?: string | null,
): string {
  const trimmed = outputDir.trim();
  if (trimmed) return trimmed;
  if (isWindows) return "C:\\EOStage\\standalone-dem";
  const candidate =
    typeof unixBaseRoot === "string" ? unixBaseRoot.trim().replace(/\/+$/, "") : "";
  if (candidate.startsWith("/") && candidate !== "/" && !candidate.startsWith("/eostage/")) {
    return candidate;
  }
  return "/tmp/eostage/standalone-dem";
}
