import test from "node:test";
import assert from "node:assert/strict";
import {
  getCachedUnixStandaloneDemRoot,
  rememberUnixStandaloneDemBaseDir,
  resetCachedUnixStandaloneDemRootForTest,
  resolveStandaloneDemOutputRoot,
} from "./standaloneDemPaths.ts";

test("resolveStandaloneDemOutputRoot always returns an absolute writable path on Windows, macOS, and Linux", () => {
  resetCachedUnixStandaloneDemRootForTest();

  const winDefault = resolveStandaloneDemOutputRoot("", true, null);
  assert.equal(winDefault, "C:\\EOStage\\standalone-dem");
  assert.match(winDefault, /^[A-Za-z]:\\/);

  const unixNoCache = resolveStandaloneDemOutputRoot("", false, null);
  assert.ok(unixNoCache.startsWith("/"), `expected absolute Unix path, got ${unixNoCache}`);
  assert.ok(
    !unixNoCache.startsWith("/eostage/"),
    `must not target unwritable /eostage: ${unixNoCache}`,
  );
  assert.notEqual(unixNoCache, "EOStage/standalone-dem");

  rememberUnixStandaloneDemBaseDir("/var/lib/test-user/.local/share/EOStage/cache", true);
  const linuxCached = resolveStandaloneDemOutputRoot("", false, getCachedUnixStandaloneDemRoot());
  assert.equal(linuxCached, "/var/lib/test-user/.local/share/EOStage/standalone-dem");

  rememberUnixStandaloneDemBaseDir(
    "/tmp/eostage-mac-profile/Application Support/EOStage/cache",
    true,
  );
  const macCached = resolveStandaloneDemOutputRoot("", false, getCachedUnixStandaloneDemRoot());
  assert.equal(macCached, "/tmp/eostage-mac-profile/Application Support/EOStage/standalone-dem");

  // Explicit user directory is preserved verbatim.
  assert.equal(resolveStandaloneDemOutputRoot("/data/dem", false, null), "/data/dem");
  assert.equal(resolveStandaloneDemOutputRoot("D:\\DEM", true, null), "D:\\DEM");

  resetCachedUnixStandaloneDemRootForTest();
});
