import assert from "node:assert/strict";
import test from "node:test";
import {
  detectMissingComponentsFromError,
  findMissingRuntimeComponents,
  hasPositiveRuntimeInstallEvidence,
  isRuntimeComponentVisibleInSettings,
  requiredComponentsForDemConversion,
  resolveRegistryPackageForHost,
} from "./runtimeComponentRequirement.ts";
import type { ExtensionRegistryEntry, RuntimeComponentsReport } from "./bridge.ts";

test("requiredComponentsForDemConversion maps datasets and vertical datums accurately", () => {
  assert.deepEqual(requiredComponentsForDemConversion("COP30"), [
    "native-gis-runtime",
    "vertical-grid-egm2008",
  ]);
  assert.deepEqual(requiredComponentsForDemConversion("FABDEM"), [
    "native-gis-runtime",
    "vertical-grid-egm2008",
  ]);
  assert.deepEqual(requiredComponentsForDemConversion("SRTM"), [
    "native-gis-runtime",
    "vertical-grid-egm96",
  ]);
  assert.deepEqual(requiredComponentsForDemConversion("NASADEM"), [
    "native-gis-runtime",
    "vertical-grid-egm96",
  ]);
  assert.deepEqual(requiredComponentsForDemConversion("NISAR_DEM"), [
    "native-gis-runtime",
  ]);
  assert.deepEqual(requiredComponentsForDemConversion("WGS84_ELLIPSOID"), [
    "native-gis-runtime",
  ]);
});

test("findMissingRuntimeComponents treats only ready + verified components as satisfied", () => {
  const report: RuntimeComponentsReport = {
    ok: true,
    install_root: "D:\\EOStage",
    manifest_found: true,
    app_version: "2.2.0",
    host_platform: "windows-x86_64",
    components: [
      {
        id: "native-gis-runtime",
        name: "Native GIS",
        kind: "runtime",
        version: "1.0.0",
        install_root: "runtime/gis",
        status: "ready",
        file_count: 10,
        total_bytes: 1024,
        verified: true,
        detail: "ok",
        capabilities: [],
      },
      {
        id: "vertical-grid-egm2008",
        name: "EGM2008",
        kind: "scientific_resource",
        version: "未就绪",
        install_root: "runtime/vertical-grids",
        status: "missing",
        file_count: 0,
        total_bytes: 0,
        verified: false,
        detail: "missing",
        capabilities: [],
      },
      {
        id: "vertical-grid-egm96",
        name: "EGM96",
        kind: "scientific_resource",
        version: "1.0.0",
        install_root: "runtime/vertical-grids",
        status: "partial",
        file_count: 1,
        total_bytes: 12,
        verified: false,
        detail: "hash mismatch",
        capabilities: [],
      },
    ],
  };

  assert.deepEqual(
    findMissingRuntimeComponents(report, ["vertical-grid-egm2008", "native-gis-runtime"]),
    ["vertical-grid-egm2008"],
  );
  assert.deepEqual(
    findMissingRuntimeComponents(report, ["native-gis-runtime", "vertical-grid-egm96"]),
    ["vertical-grid-egm96"],
  );
  assert.deepEqual(findMissingRuntimeComponents(null, ["native-gis-runtime"]), [
    "native-gis-runtime",
  ]);
});

test("detectMissingComponentsFromError identifies GIS engine and vertical grid failures", () => {
  assert.deepEqual(
    detectMissingComponentsFromError({
      ok: false,
      code: "V3_STORE_READINESS_UNSUPPORTED",
      context: "formal_dem_download",
      error: "当前未安装本地 Native GIS Engine (GDAL / PROJ) 运行组件，暂无法执行 DEM 规划、拼接与下载。",
    }),
    ["native-gis-runtime"],
  );
  assert.deepEqual(
    detectMissingComponentsFromError({
      ok: false,
      code: "V3_STORE_READINESS_UNSUPPORTED",
      context: "formal_dem_credential",
      error: "缺少 OpenTopography API Key",
    }),
    [],
  );
  assert.deepEqual(
    detectMissingComponentsFromError({
      code: "V3_STORE_READINESS_UNSUPPORTED",
      message_key: "application_service.dem_native_gis_unavailable",
    }),
    ["native-gis-runtime"],
  );
  assert.deepEqual(
    detectMissingComponentsFromError({
      code: "GIS_ENGINE_UNAVAILABLE",
      message_zh: "本地地理读写组件未安装",
    }),
    ["native-gis-runtime"],
  );
  assert.deepEqual(
    detectMissingComponentsFromError("XYZ_STITCH_UNAVAILABLE: COG export requires Native GIS"),
    ["native-gis-runtime"],
  );
  assert.deepEqual(
    detectMissingComponentsFromError({
      code: "GCJ02_RECTIFICATION_UNAVAILABLE",
      message: "GCJ-02 rectification requires GDAL",
    }),
    ["native-gis-runtime"],
  );
  assert.deepEqual(
    detectMissingComponentsFromError("GIS_RUNTIME_UNAVAILABLE: native runtime missing"),
    ["native-gis-runtime"],
  );
  assert.deepEqual(
    detectMissingComponentsFromError("VERTICAL_GRID_MISSING: vertical grid EGM2008 is not bundled"),
    ["vertical-grid-egm2008"],
  );
  assert.deepEqual(
    detectMissingComponentsFromError(
      { code: "VERTICAL_GRID_IDENTITY_MISMATCH", message_zh: "高程基准网格校验失败" },
      { sourceDatumOrDataset: "SRTM" },
    ),
    ["vertical-grid-egm96"],
  );
  assert.deepEqual(
    detectMissingComponentsFromError({ code: "DISK_LOW", message_zh: "磁盘空间不足" }),
    [],
  );
});

test("resolveRegistryPackageForHost selects matching platform_packages entry first", () => {
  const entry: ExtensionRegistryEntry = {
    id: "native-gis-runtime",
    name: "Native GIS",
    kind: "component",
    version: "1.0.0",
    description: "GDAL/PROJ",
    package: "https://example.invalid/macos.zip",
    sha256: "a".repeat(64),
    size: 100,
    install_root: "runtime/gis",
    platform_packages: {
      "windows-x86_64": {
        package: "https://example.invalid/win.zip",
        sha256: "b".repeat(64),
        size: 200,
      },
    },
  };

  assert.deepEqual(resolveRegistryPackageForHost(entry, "windows-x86_64"), {
    url: "https://example.invalid/win.zip",
    sha256: "b".repeat(64),
    size: 200,
  });
  assert.deepEqual(resolveRegistryPackageForHost(entry, "macos-aarch64"), {
    url: "https://example.invalid/macos.zip",
    sha256: "a".repeat(64),
    size: 100,
  });
});

test("resolveRegistryPackageForHost returns null on unsupported Linux platform instead of macOS fallback", () => {
  const gisEntry: ExtensionRegistryEntry = {
    id: "native-gis-runtime",
    name: "Native GIS",
    kind: "component",
    version: "1.0.0",
    description: "GDAL/PROJ",
    package: "https://example.invalid/native-gis-runtime-1.0.0.zip",
    sha256: "a".repeat(64),
    size: 14_025_059,
    install_root: "runtime/gis",
    platforms: ["macos-aarch64", "windows-x86_64"],
    platform_packages: {
      "macos-aarch64": {
        package: "https://example.invalid/native-gis-runtime-1.0.0.zip",
        sha256: "a".repeat(64),
        size: 14_025_059,
      },
      "windows-x86_64": {
        package: "https://example.invalid/native-gis-runtime-1.0.0-windows-x86_64.zip",
        sha256: "b".repeat(64),
        size: 25_572_230,
      },
    },
  };
  assert.equal(resolveRegistryPackageForHost(gisEntry, "linux-x86_64"), null);
  assert.equal(resolveRegistryPackageForHost(gisEntry, "linux-x64"), null);
  assert.deepEqual(resolveRegistryPackageForHost(gisEntry, "darwin-arm64"), {
    url: "https://example.invalid/native-gis-runtime-1.0.0.zip",
    sha256: "a".repeat(64),
    size: 14_025_059,
  });

  const gridEntry: ExtensionRegistryEntry = {
    id: "vertical-grid-egm96",
    name: "EGM96",
    kind: "component",
    version: "1.0.0",
    description: "EGM96 grid",
    package: "https://example.invalid/vertical-grid-egm96-1.0.0.zip",
    sha256: "c".repeat(64),
    size: 2_710_815,
    install_root: "runtime/vertical-grids",
    platforms: ["windows-x86_64", "macos-aarch64", "macos-x86_64", "linux-x86_64", "linux-aarch64"],
  };
  assert.deepEqual(resolveRegistryPackageForHost(gridEntry, "linux-x86_64"), {
    url: "https://example.invalid/vertical-grid-egm96-1.0.0.zip",
    sha256: "c".repeat(64),
    size: 2_710_815,
  });
});

test("resolveComponentEstimatedDiskBytes distinguishes darwin-arm64 from windows hosts", async () => {
  const { resolveComponentEstimatedDiskBytes } = await import("./runtimeComponentRequirement.ts");
  assert.equal(
    resolveComponentEstimatedDiskBytes("native-gis-runtime", null, null, "darwin-arm64"),
    45_700_000,
  );
  assert.equal(
    resolveComponentEstimatedDiskBytes("native-gis-runtime", null, null, "macos-aarch64"),
    45_700_000,
  );
  assert.equal(
    resolveComponentEstimatedDiskBytes("native-gis-runtime", null, null, "windows-x86_64"),
    82_000_000,
  );
});

test("isRuntimeComponentVisibleInSettings hides uninstalled placeholders while preserving installed copies and shipped components", () => {
  // compat-worker is always hidden regardless of status or installation evidence
  for (const status of ["missing", "partial", "ready"]) {
    assert.equal(
      isRuntimeComponentVisibleInSettings({
        id: "compat-worker",
        status,
        file_count: 2,
        total_bytes: 1024,
      }),
      false,
      `compat-worker (${status}) must always be hidden`,
    );
  }

  // Uninstalled placeholder managed CLI cards are hidden when there is zero install evidence
  for (const placeholderId of ["whitebox-cli", "duckdb-cli", "rustgis-cli"]) {
    for (const status of ["missing", "planned", "coming_soon", "unavailable", " PLANNED "]) {
      assert.equal(
        isRuntimeComponentVisibleInSettings(
          { id: placeholderId, status, file_count: 0, total_bytes: 0 },
          { underDevelopment: true },
        ),
        false,
        `${placeholderId} (${status}) without install evidence should be hidden`,
      );
    }

    // Installed ready, partial, or positive file/byte/list evidence stays visible
    for (const installed of [
      { id: placeholderId, status: "ready", file_count: 1, total_bytes: 1024 },
      { id: placeholderId, status: "partial", file_count: 1, total_bytes: 512 },
      { id: placeholderId, status: "missing", file_count: 1, total_bytes: 0 },
      { id: placeholderId, status: "missing", file_count: 0, total_bytes: 256 },
      { id: placeholderId, status: "missing", installed_file_count: 1 },
      { id: placeholderId, status: "missing", installed_size_bytes: 512 },
      { id: placeholderId, status: "missing", installed_files: ["bin/tool"] },
    ]) {
      assert.equal(hasPositiveRuntimeInstallEvidence(installed), true);
      assert.equal(
        isRuntimeComponentVisibleInSettings(installed, { underDevelopment: true }),
        true,
        `${placeholderId} with install evidence ${JSON.stringify(installed)} must stay visible`,
      );
    }
  }

  // Generic future planned/coming_soon/unavailable/underDevelopment placeholders without evidence stay hidden
  for (const status of ["planned", "coming_soon", "unavailable", " PLANNED ", "Coming_Soon"]) {
    assert.equal(
      isRuntimeComponentVisibleInSettings({
        id: "future-runtime",
        status,
        file_count: 0,
        total_bytes: 0,
      }),
      false,
      `status ${status} without install evidence should be hidden`,
    );
  }
  assert.equal(
    isRuntimeComponentVisibleInSettings(
      { id: "future-under-dev", status: "missing", file_count: 0, total_bytes: 0 },
      { underDevelopment: true },
    ),
    false,
  );
  assert.equal(
    isRuntimeComponentVisibleInSettings(
      { id: "future-under-dev", status: "partial", file_count: 1, total_bytes: 128 },
      { underDevelopment: true },
    ),
    true,
  );

  // Real shipped/installable components stay visible across all standard statuses
  for (const shippedId of [
    "eostage-core",
    "native-gis-runtime",
    "vertical-grid-egm96",
    "vertical-grid-egm2008",
  ]) {
    for (const status of ["ready", "partial", "missing"]) {
      assert.equal(
        isRuntimeComponentVisibleInSettings({
          id: shippedId,
          status,
          file_count: 0,
          total_bytes: 0,
        }),
        true,
        `${shippedId} (${status}) should stay visible in Settings runtime list`,
      );
    }
  }
});
