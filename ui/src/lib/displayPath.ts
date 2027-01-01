/**
 * Pure display-only path helpers for Settings / Runtime UI surfaces.
 * Never mutate stored paths or IPC payloads with these helpers.
 */

/**
 * Strip Windows verbatim extended-length prefixes for human-readable UI display:
 * - `\\?\UNC\server\share\...` -> `\\server\share\...`
 * - `\\?\C:\...` (or `\\?\C:/...`) -> `C:\...` (or `C:/...`)
 *
 * Non-verbatim paths (including leading/trailing whitespace such as `" . "`) are
 * returned unchanged.
 */
export function stripWindowsVerbatimPrefix(rawPath: string): string {
  if (!rawPath) return rawPath;
  if (/^\\\\\?\\UNC\\/i.test(rawPath)) {
    return `\\\\${rawPath.slice(8)}`;
  }
  if (/^\\\\\?\\[A-Za-z]:[\\/]/.test(rawPath)) {
    return rawPath.slice(4);
  }
  return rawPath;
}

/**
 * Format a runtime component `install_root` for display.
 * Exact `"."`, `""`, or nullish values display the localized bundled label.
 * Whitespace-padded strings like `" . "` are preserved verbatim.
 */
export function formatRuntimeInstallPathForDisplay(
  installRoot: string | null | undefined,
  bundledLabel: string,
): string {
  if (installRoot == null || installRoot === "" || installRoot === ".") {
    return bundledLabel;
  }
  return stripWindowsVerbatimPrefix(installRoot);
}
