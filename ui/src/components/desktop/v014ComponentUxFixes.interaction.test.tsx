import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY } from "../../i18n";
import {
  clearRuntimeRegistryReportCacheForTests,
  RUNTIME_REGISTRY_REPORT_CACHE_KEY,
  RuntimeToolsSettingsSection,
} from "./PluginsAndSkillsPage";
import { RuntimeComponentPromptModal } from "./RuntimeComponentPromptModal";
import { StatusBadge } from "./DesktopDownloadDrawer";
import { isDemTaskConvertingPhase } from "../../shell/api/accountLogic";
import {
  ManualConditionsPanel,
  type ManualConditionsPanelProps,
} from "./ManualConditionsPanel";
import type {
  ExtensionRegistryReport,
  RuntimeComponentInstallRequest,
  RuntimeComponentInstallResult,
  RuntimeComponentsReport,
} from "../../lib/bridge";
import type { SourceDescriptor } from "../../shell/api/types";

test.afterEach(() => {
  cleanup();
  clearRuntimeRegistryReportCacheForTests();
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
});

const mockRegistryReport: ExtensionRegistryReport = {
  ok: true,
  source_url: "https://api.gitcode.com/api/v5/repos/hhanmj/eostage-hub/raw/registry.json",
  updated_at: "2026-12-20T00:00:00Z",
  blocked_count: 0,
  entries: [
    {
      id: "native-gis-runtime",
      name: "Native GIS Engine",
      kind: "component",
      version: "1.2.0",
      description: "GDAL/PROJ runtime",
      package: "https://example.invalid/native-gis-win64.zip",
      sha256: "a".repeat(64),
      size: 25_000_000,
      install_root: "runtime/gis",
      platform_packages: {
        "windows-x86_64": {
          package: "https://example.invalid/native-gis-win64.zip",
          sha256: "a".repeat(64),
          size: 25_000_000,
        },
      },
    },
    {
      id: "vertical-grid-egm96",
      name: "EGM96 Grid",
      kind: "component",
      version: "1.0.0",
      description: "EGM96 geoid grid",
      package: "https://example.invalid/egm96.zip",
      sha256: "b".repeat(64),
      size: 2_700_000,
      install_root: "runtime/vertical-grids",
    },
    {
      id: "vertical-grid-egm2008",
      name: "EGM2008 Grid",
      kind: "component",
      version: "1.0.0",
      description: "EGM2008 geoid grid",
      package: "https://example.invalid/egm2008.zip",
      sha256: "c".repeat(64),
      size: 80_000_000,
      install_root: "runtime/vertical-grids",
    },
  ],
};

const mockRuntimeComponentsReport: RuntimeComponentsReport = {
  ok: true,
  install_root: "C:\\EOStage",
  manifest_found: false,
  app_version: "0.1.4",
  host_platform: "windows-x86_64",
  components: [
    {
      id: "native-gis-runtime",
      name: "Native GIS Engine",
      kind: "gis",
      status: "missing",
      version: "",
      install_path: "runtime/gis",
      total_bytes: 0,
      detail: "missing",
      can_install: true,
      can_uninstall: false,
    },
    {
      id: "vertical-grid-egm96",
      name: "EGM96 Grid",
      kind: "grid",
      status: "missing",
      version: "",
      install_path: "runtime/vertical-grids",
      total_bytes: 0,
      detail: "missing",
      can_install: true,
      can_uninstall: false,
    },
    {
      id: "vertical-grid-egm2008",
      name: "EGM2008 Grid",
      kind: "grid",
      status: "missing",
      version: "",
      install_path: "runtime/vertical-grids",
      total_bytes: 0,
      detail: "missing",
      can_install: true,
      can_uninstall: false,
    },
  ],
};

// ============================================================================
// Fix 1: Cache-First Mirror Buttons + Ordered Multi-Component Install Queue
// ============================================================================

test("Fix 1a: cached registryReport renders mirror install buttons immediately before background refresh completes and ignores transient errors", async () => {
  window.localStorage.setItem(
    RUNTIME_REGISTRY_REPORT_CACHE_KEY,
    JSON.stringify(mockRegistryReport),
  );

  let rejectRefresh: ((err: Error) => void) | null = null;
  const pendingRefresh = new Promise<ExtensionRegistryReport>((_, reject) => {
    rejectRefresh = reject;
  });

  const view = render(
    <I18nProvider>
      <RuntimeToolsSettingsSection
        fetchRegistryOverride={() => pendingRefresh}
        getRuntimeComponentsOverride={async () => mockRuntimeComponentsReport}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("mirror-install-btn-native-gis-runtime") !== null);
    assert.ok(view.queryByTestId("mirror-install-btn-vertical-grid-egm96") !== null);
    assert.ok(view.queryByTestId("mirror-install-btn-vertical-grid-egm2008") !== null);
  });

  // Even if background refresh fails, cached mirror buttons must NEVER flash away.
  rejectRefresh?.(new Error("transient network error"));
  await new Promise((r) => setTimeout(r, 40));

  assert.ok(view.queryByTestId("mirror-install-btn-native-gis-runtime") !== null);
  assert.ok(view.queryByTestId("mirror-install-btn-vertical-grid-egm96") !== null);
});

test("Fix 1b: corrupted localStorage registry cache is ignored gracefully", async () => {
  window.localStorage.setItem(RUNTIME_REGISTRY_REPORT_CACHE_KEY, "{broken-json");
  const view = render(
    <I18nProvider>
      <RuntimeToolsSettingsSection
        fetchRegistryOverride={async () => mockRegistryReport}
        getRuntimeComponentsOverride={async () => mockRuntimeComponentsReport}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("mirror-install-btn-native-gis-runtime") !== null);
  });
});

test("Fix 1c: multi-component install clicks run strictly sequentially with cancel active and remove queued controls", async () => {
  const startedOrder: string[] = [];
  const cancelledIds: string[] = [];
  const resolvers = new Map<
    string,
    {
      resolve: (res: RuntimeComponentInstallResult) => void;
      reject: (err: unknown) => void;
    }
  >();

  const view = render(
    <I18nProvider>
      <RuntimeToolsSettingsSection
        fetchRegistryOverride={async () => mockRegistryReport}
        getRuntimeComponentsOverride={async () => mockRuntimeComponentsReport}
        installRuntimeComponentOverride={(req: RuntimeComponentInstallRequest) => {
          startedOrder.push(req.component_id);
          return new Promise<RuntimeComponentInstallResult>((resolve, reject) => {
            resolvers.set(req.component_id, { resolve, reject });
          });
        }}
        cancelRuntimeComponentInstallOverride={async (componentId) => {
          if (componentId) {
            cancelledIds.push(componentId);
            resolvers.get(componentId)?.reject({
              code: "E_COMPONENT_INSTALL_CANCELLED",
              context: "E_COMPONENT_INSTALL_CANCELLED: 用户已取消组件安装",
            });
          }
          return { ok: true, cancelled: true, cancelled_count: 1, component_id: componentId ?? null };
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("mirror-install-btn-native-gis-runtime") !== null);
    assert.ok(view.queryByTestId("mirror-install-btn-vertical-grid-egm96") !== null);
    assert.ok(view.queryByTestId("mirror-install-btn-vertical-grid-egm2008") !== null);
  });

  // Click all 3 back-to-back
  fireEvent.click(view.getByTestId("mirror-install-btn-native-gis-runtime"));
  fireEvent.click(view.getByTestId("mirror-install-btn-vertical-grid-egm96"));
  fireEvent.click(view.getByTestId("mirror-install-btn-vertical-grid-egm2008"));

  await waitFor(() => {
    assert.deepEqual(startedOrder, ["native-gis-runtime"]);
    assert.ok(view.queryByTestId("cancel-install-btn-native-gis-runtime") !== null);
    assert.ok(view.queryByTestId("remove-queued-install-btn-vertical-grid-egm96") !== null);
    assert.ok(view.queryByTestId("remove-queued-install-btn-vertical-grid-egm2008") !== null);
    assert.match(
      view.getByTestId("mirror-install-btn-vertical-grid-egm96").textContent || "",
      /#1/,
    );
    assert.match(
      view.getByTestId("mirror-install-btn-vertical-grid-egm2008").textContent || "",
      /#2/,
    );
  });

  // Remove EGM2008 from queue immediately
  fireEvent.click(view.getByTestId("remove-queued-install-btn-vertical-grid-egm2008"));
  await waitFor(() => {
    assert.equal(view.queryByTestId("remove-queued-install-btn-vertical-grid-egm2008"), null);
  });

  // Cancel active native-gis-runtime -> should advance to vertical-grid-egm96 and NEVER start egm2008
  fireEvent.click(view.getByTestId("cancel-install-btn-native-gis-runtime"));

  await waitFor(() => {
    assert.deepEqual(cancelledIds, ["native-gis-runtime"]);
    assert.deepEqual(startedOrder, ["native-gis-runtime", "vertical-grid-egm96"]);
    assert.ok(view.queryByTestId("cancel-install-btn-vertical-grid-egm96") !== null);
  });

  resolvers.get("vertical-grid-egm96")?.resolve({
    ok: true,
    component_id: "vertical-grid-egm96",
    version: "1.0.0",
    sha256: "b".repeat(64),
    bytes_installed: 2_700_000,
    install_path: "runtime/vertical-grids",
    status: "ready",
    detail: "ok",
  });

  await waitFor(() => {
    assert.equal(view.queryByTestId("cancel-install-btn-vertical-grid-egm96"), null);
  });
  assert.deepEqual(startedOrder, ["native-gis-runtime", "vertical-grid-egm96"]);
});

// ============================================================================
// Fix 2: Cancellable RuntimeComponentPromptModal
// ============================================================================

test("Fix 2a: RuntimeComponentPromptModal cancels mid-install, aborts remaining components, and unlocks fallback button", async () => {
  const installedCalls: string[] = [];
  const cancelCalls: Array<string | undefined> = [];
  let rejectFirstInstall: ((err: unknown) => void) | null = null;
  let fallbackClicked = 0;

  const view = render(
    <I18nProvider>
      <RuntimeComponentPromptModal
        open={true}
        missingComponents={["native-gis-runtime", "vertical-grid-egm2008"]}
        reason="dem_download_convert"
        fallbackActionLabel="仅下载原始 GeoTIFF"
        onFallbackAction={() => {
          fallbackClicked += 1;
        }}
        onOpenRuntimeSettings={() => {}}
        onClose={() => {}}
        fetchRegistryOverride={async () => mockRegistryReport}
        getRuntimeComponentsOverride={async () => mockRuntimeComponentsReport}
        installRuntimeComponentOverride={(req) => {
          installedCalls.push(req.component_id);
          return new Promise<RuntimeComponentInstallResult>((_, reject) => {
            rejectFirstInstall = reject;
          });
        }}
        cancelRuntimeComponentInstallOverride={async (componentId) => {
          cancelCalls.push(componentId);
          rejectFirstInstall?.({ code: "E_COMPONENT_INSTALL_CANCELLED" });
          return { ok: true, cancelled: true };
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("runtime-prompt-install-btn") !== null);
  });

  fireEvent.click(view.getByTestId("runtime-prompt-install-btn"));

  await waitFor(() => {
    assert.ok(view.queryByTestId("runtime-prompt-cancel-install-btn") !== null);
    assert.equal((view.getByTestId("runtime-prompt-close-btn") as HTMLButtonElement).disabled, false);
  });

  fireEvent.click(view.getByTestId("runtime-prompt-cancel-install-btn"));

  await waitFor(() => {
    assert.deepEqual(cancelCalls, ["native-gis-runtime"]);
    assert.ok(view.queryByTestId("runtime-prompt-cancelled-notice") !== null);
    assert.equal(view.queryByTestId("runtime-prompt-error"), null);
    assert.equal(
      (view.getByTestId("runtime-prompt-fallback-btn") as HTMLButtonElement).disabled,
      false,
    );
  });

  // Remaining component must NOT have been started
  assert.deepEqual(installedCalls, ["native-gis-runtime"]);

  // User can immediately choose fallback raw GeoTIFF download
  fireEvent.click(view.getByTestId("runtime-prompt-fallback-btn"));
  assert.equal(fallbackClicked, 1);
});

test("Fix 2b: Escape key cancels active install and closes RuntimeComponentPromptModal cleanly", async () => {
  const cancelCalls: Array<string | undefined> = [];
  let closed = 0;

  const view = render(
    <I18nProvider>
      <RuntimeComponentPromptModal
        open={true}
        missingComponents={["native-gis-runtime"]}
        reason="dem_download_convert"
        onOpenRuntimeSettings={() => {}}
        onClose={() => {
          closed += 1;
        }}
        fetchRegistryOverride={async () => mockRegistryReport}
        getRuntimeComponentsOverride={async () => mockRuntimeComponentsReport}
        installRuntimeComponentOverride={() => new Promise(() => {})}
        cancelRuntimeComponentInstallOverride={async (componentId) => {
          cancelCalls.push(componentId);
          return { ok: true, cancelled: true };
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("runtime-prompt-install-btn") !== null);
  });

  fireEvent.click(view.getByTestId("runtime-prompt-install-btn"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("runtime-prompt-cancel-install-btn") !== null);
  });

  fireEvent.keyDown(window, { key: "Escape" });
  assert.equal(closed, 1);
  assert.deepEqual(cancelCalls, ["native-gis-runtime"]);
});

// ============================================================================
// Fix 3: DEM Outer Task Card Badge (Downloading vs Converting)
// ============================================================================

test("Fix 3: DEM outer task badge shows Downloading while fetching tiles and Converting only during local post-processing", () => {
  const downloadingDemTask = {
    status: "running",
    category: "dem_convert",
    done_bytes: 5_000_000,
    total_bytes: 20_000_000,
    bytes_per_second: 1_500_000,
    scene_items: [
      { status: "running", done_bytes: 5_000_000, total_bytes: 20_000_000 },
    ],
  };
  const convertingDemTask = {
    status: "running",
    category: "dem_convert",
    done_bytes: 20_000_000,
    total_bytes: 20_000_000,
    bytes_per_second: 0,
    scene_items: [
      { status: "running", done_bytes: 20_000_000, total_bytes: 20_000_000 },
    ],
  };
  const rawOnlyDemTask = {
    ...convertingDemTask,
    frozen_search_params: {
      dem_convert_to_wgs84_ellipsoid: false,
      dem_export_sarscape: false,
    },
  };

  assert.equal(isDemTaskConvertingPhase(downloadingDemTask), false);
  assert.equal(isDemTaskConvertingPhase(convertingDemTask), true);
  assert.equal(isDemTaskConvertingPhase(rawOnlyDemTask), false);

  const view = render(
    <I18nProvider>
      <div data-testid="badge-downloading">
        <StatusBadge
          status="running"
          category="dem_convert"
          converting={isDemTaskConvertingPhase(downloadingDemTask)}
        />
      </div>
      <div data-testid="badge-converting">
        <StatusBadge
          status="running"
          category="dem_convert"
          converting={isDemTaskConvertingPhase(convertingDemTask)}
        />
      </div>
    </I18nProvider>,
  );

  assert.equal(view.getByTestId("badge-downloading").textContent?.trim(), "下载中");
  assert.equal(view.getByTestId("badge-converting").textContent?.trim(), "转换中");
});

// ============================================================================
// Fix 4: Already-WGS84-Ellipsoid DEMs (NISAR_DEM / *_ELLIPSOIDAL)
// ============================================================================

const demSourceDescriptor: SourceDescriptor = {
  resource_id: "dem.nisar-dem.v1",
  group_id: "nisar-dem",
  display_name_zh: "NISAR DEM",
  family: "dem",
  search_mode: "dem",
  filter_schema_id: null,
  filter_schema_revision: null,
  result_cap: 100,
  accounts: [],
  network_default: "direct",
  availability: "available",
  availability_reason_zh: null,
};

function demPanelProps(overrides: Partial<ManualConditionsPanelProps> = {}): ManualConditionsPanelProps {
  return {
    scientificMode: "dem",
    onScientificModeChange: () => {},
    onResetParams: () => {},
    availableSources: [demSourceDescriptor],
    activeResourceId: demSourceDescriptor.resource_id,
    onSelectSource: () => {},
    productType: "SLC",
    onProductTypeChange: () => {},
    workingAoi: { west: 120.0, east: 121.0, south: 30.0, north: 31.0, crs: "EPSG:4326" },
    workingGeometry: null,
    aoiLabel: "Test AOI",
    onReplaceAoi: async () => {},
    onPreviewAdminGeometry: () => {},
    onImportVectorSuccess: () => {},
    startDate: "2026-01-01",
    endDate: "2026-10-01",
    onStartDateChange: () => {},
    onEndDateChange: () => {},
    orbitDirection: "all",
    onOrbitDirectionChange: () => {},
    relativeOrbit: null,
    onRelativeOrbitChange: () => {},
    frame: null,
    onFrameChange: () => {},
    searching: false,
    onTriggerSearch: () => {},
    demSource: "NISAR_DEM",
    autoConvertEllipsoid: true,
    exportSarscape: true,
    onToggleExportSarscape: () => {},
    ...overrides,
  };
}

test("Fix 4a: NISAR_DEM and *_ELLIPSOIDAL omit redundant ellipsoid checkbox, show no-geoid badge, keep SARscape checkable, and omit _ellipsoid.tif in preview", async () => {
  for (const dataset of ["NISAR_DEM", "SRTM_GL1_ELLIPSOIDAL", "AW3D30_ELLIPSOIDAL"]) {
    let sarscapeToggled = 0;
    const view = render(
      <I18nProvider>
        <ManualConditionsPanel
          {...demPanelProps({
            demSource: dataset,
            onToggleExportSarscape: () => {
              sarscapeToggled += 1;
            },
          })}
        />
      </I18nProvider>,
    );

    const badge = view.getByTestId("dem-geoid-not-needed-badge");
    assert.ok((badge.textContent || "").includes("无需水准面转换"));
    assert.equal((view.container.textContent || "").includes("水准面模型：WGS84"), false);

    // Must NOT render checkable WGS84 ellipsoid checkbox
    assert.equal(view.queryByTestId("dem-toggle-wgs84-ellipsoid"), null);
    const infoRow = view.getByTestId("dem-already-wgs84-ellipsoid-info");
    assert.ok((infoRow.textContent || "").includes("原始数据已为 WGS84 椭球高，无需转换"));

    // SARscape checkbox remains independently checkable
    const sarscapeCheckbox = view.getByTestId("dem-toggle-export-sarscape");
    fireEvent.click(sarscapeCheckbox);
    assert.equal(sarscapeToggled, 1);

    // Preview plan must omit _ellipsoid.tif and show native no-conversion datum plan
    fireEvent.click(view.getByTestId("dem-preview-plan-btn"));
    await waitFor(() => {
      const summary = view.getByTestId("dem-preview-plan-summary");
      const text = summary.textContent || "";
      assert.ok(text.includes("WGS84 椭球高（原生，无需转换）"));
      assert.equal(text.includes("WGS84 椭球高 → WGS84 椭球高"), false);
      assert.equal(text.includes("_ellipsoid.tif"), false);
    });

    view.unmount();
  }
});

test("Fix 4b: orthometric DEM (COP30) still renders geoid model and checkable WGS84 ellipsoid checkbox", () => {
  const view = render(
    <I18nProvider>
      <ManualConditionsPanel
        {...demPanelProps({
          demSource: "COP30",
        })}
      />
    </I18nProvider>,
  );

  assert.equal(view.queryByTestId("dem-geoid-not-needed-badge"), null);
  assert.equal(view.queryByTestId("dem-already-wgs84-ellipsoid-info"), null);
  assert.ok(view.queryByTestId("dem-toggle-wgs84-ellipsoid") !== null);
  assert.ok((view.container.textContent || "").includes("EGM2008"));
});
