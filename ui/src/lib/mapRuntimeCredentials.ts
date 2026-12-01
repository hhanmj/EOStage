const BUILT_IN_TIANDITU_APPLICATION_TOKEN = "5e1557a5184dde180d7bf5c8cc4ca8e8";

export const TIANDITU_TOKEN_CONSOLE_URL = "https://console.tianditu.gov.cn/api/key";
export const TIANDITU_TOKEN_UPDATED_EVENT = "eostage:tianditu-token-updated";

export function parseTiandituTokens(userOverride: string | null | undefined): string[] {
  if (!userOverride) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of userOverride.split(/[,;\r\n]+/)) {
    const trimmed = part.trim();
    if (trimmed && !seen.has(trimmed)) {
      seen.add(trimmed);
      out.push(trimmed);
    }
  }
  return out;
}

/** Runtime-only resolution: persisted settings remain an optional user override (first key for WebView tiles). */
export function effectiveTiandituToken(userOverride: string | null | undefined): string {
  return parseTiandituTokens(userOverride)[0] || BUILT_IN_TIANDITU_APPLICATION_TOKEN;
}

export function hasEffectiveTiandituToken(userOverride: string | null | undefined): boolean {
  return effectiveTiandituToken(userOverride).length > 0;
}
