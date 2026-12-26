import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY } from "../../i18n";
import {
  clearRuntimeRegistryReportCacheForTests,
  loadCachedRuntimeRegistryReport,
  RUNTIME_REGISTRY_REPORT_CACHE_KEY,
  RuntimeToolsSettingsSection,
} from "./PluginsAndSkillsPage";
import { RuntimeComponentPromptModal } from "./RuntimeComponentPromptModal";
import { DesktopDownloadDrawer, StatusBadge } from "./DesktopDownloadDrawer";
import { isDemTaskConvertingPhase } from "../../shell/api/accountLogic";
import { mapStoreTaskSummaryToApplicationTask } from "../../shell/api/production";
import { parseStoreTaskSummary } from "../../shell/api/taskOverviewParser";
import { parseCoreTaskSummary } from "../../lib/coreRestoreProjection";
import { standaloneDemSourceDatum } from "../../lib/bridge";
import { pushGeoVectorLayerToMap } from "../../lib/geoVectorClient";
import {
  ManualConditionsPanel,
  resolveEffectiveDemSourceDatum,
  type ManualConditionsPanelProps,
} from "./ManualConditionsPanel";
import {
  runDedicatedDownloadPreparation,
  type DesktopPendingDownloadPreparation,
} from "../../lib/pendingDownloadPreparations";
import { GeeLayerStackHud } from "./GeeLayerStackAndSwipe";
import {
  pushGeeMapLayer,
  resetWorkspaceGeeLayers,
} from "../../lib/geeCloudSuiteClient";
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
  resetWorkspaceGeeLayers("manual");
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
      assert.ok(text.includes("原生 WGS84 椭球高"));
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

// ============================================================================
// Fix 5: Instant Optimistic Preparation Card for DEM & Orbit Downloads
// ============================================================================

test("Fix 5a: DEM download inserts optimistic preparing card immediately before backend resolves and clears on success", async () => {
  let resolveExecute: ((ok: boolean) => void) | null = null;
  let successCalls = 0;
  let busyHistory: boolean[] = [];

  function Harness() {
    const [preps, setPreps] = React.useState<DesktopPendingDownloadPreparation[]>([]);
    const [drawerOpen, setDrawerOpen] = React.useState(false);
    const startDem = () => {
      const p = runDedicatedDownloadPreparation({
        prepId: "prep-dem-test-1",
        title: "Copernicus DEM 30m",
        count: 2,
        outputRoot: "C:\\EOStage\\DEM",
        resourceId: "dem.cop30.v1",
        snapshotBaselineTaskIds: () => [],
        setPendingPreparations: setPreps,
        setDownloadBusy: (busy) => busyHistory.push(busy),
        clearLastTriggerError: () => {},
        getLastTriggerError: () => null,
        fallbackErrorText: "操作失败",
        formatError: (e) => String(e),
        resolveAccountAction: () => ({}),
        execute: () =>
          new Promise<boolean>((resolve) => {
            resolveExecute = resolve;
          }),
        isMounted: () => true,
        isStaleContext: () => false,
        onSuccess: () => {
          successCalls += 1;
        },
        onErrorNotice: () => {},
      });
      setDrawerOpen(true);
      void p;
    };
    return (
      <I18nProvider>
        <button type="button" data-testid="trigger-dem-prep" onClick={startDem}>
          Start DEM
        </button>
        <DesktopDownloadDrawer
          open={drawerOpen}
          onClose={() => setDrawerOpen(false)}
          c1Tasks={[]}
          pendingPreparations={preps}
          onTaskAction={async () => {}}
          onOpenTaskOutput={async () => {}}
        />
      </I18nProvider>
    );
  }

  const view = render(<Harness />);
  fireEvent.click(view.getByTestId("trigger-dem-prep"));

  // Optimistic preparing card appears immediately before backend promise settles
  await waitFor(() => {
    const card = view.container.querySelector('[data-download-preparation-card="prep-dem-test-1"]');
    assert.ok(card !== null);
    assert.ok((card.textContent || "").includes("Copernicus DEM 30m"));
    assert.ok((card.textContent || "").includes("正在创建下载任务"));
  });
  assert.equal(busyHistory[0], true);

  // Backend succeeds -> card clears, onSuccess fires, downloadBusy resets
  resolveExecute?.(true);
  await waitFor(() => {
    const card = view.container.querySelector('[data-download-preparation-card="prep-dem-test-1"]');
    assert.equal(card, null);
  });
  assert.equal(successCalls, 1);
  assert.equal(busyHistory[busyHistory.length - 1], false);
});

test("Fix 5b: Orbit download transitions to failed preparation card with retry and recovers cleanly on retry", async () => {
  let attempt = 0;
  let lastErr: string | null = null;
  let successCalls = 0;
  const notices: string[] = [];

  function Harness() {
    const [preps, setPreps] = React.useState<DesktopPendingDownloadPreparation[]>([]);
    const [drawerOpen, setDrawerOpen] = React.useState(false);
    const startOrbit = () => {
      const p = runDedicatedDownloadPreparation({
        prepId: "prep-orbit-test-1",
        title: "Sentinel-1 精密轨道 (POEORB)",
        count: 3,
        outputRoot: "C:\\EOStage\\Orbits",
        resourceId: "orbit.sentinel-1.poeorb.v1",
        snapshotBaselineTaskIds: () => [],
        setPendingPreparations: setPreps,
        setDownloadBusy: () => {},
        clearLastTriggerError: () => {
          lastErr = null;
        },
        getLastTriggerError: () => lastErr,
        fallbackErrorText: "操作失败",
        formatError: (e) => String(e),
        resolveAccountAction: () => ({}),
        execute: async () => {
          attempt += 1;
          if (attempt === 1) {
            lastErr = "CDSE 轨道索引超时";
            return false;
          }
          return true;
        },
        isMounted: () => true,
        isStaleContext: () => false,
        onSuccess: () => {
          successCalls += 1;
        },
        onErrorNotice: (msg) => notices.push(msg),
      });
      setDrawerOpen(true);
      void p;
    };
    return (
      <I18nProvider>
        <button type="button" data-testid="trigger-orbit-prep" onClick={startOrbit}>
          Start Orbit
        </button>
        <DesktopDownloadDrawer
          open={drawerOpen}
          onClose={() => setDrawerOpen(false)}
          c1Tasks={[]}
          pendingPreparations={preps}
          onTaskAction={async () => {}}
          onOpenTaskOutput={async () => {}}
        />
      </I18nProvider>
    );
  }

  const view = render(<Harness />);
  fireEvent.click(view.getByTestId("trigger-orbit-prep"));

  await waitFor(() => {
    const card = view.container.querySelector('[data-download-preparation-card="prep-orbit-test-1"]');
    assert.ok(card !== null);
    assert.ok((card.textContent || "").includes("CDSE 轨道索引超时"));
    assert.ok(view.queryByTestId("prep-retry-btn") !== null);
  });
  assert.deepEqual(notices, ["CDSE 轨道索引超时"]);

  // Click Retry -> succeeds and clears failed card
  fireEvent.click(view.getByTestId("prep-retry-btn"));
  await waitFor(() => {
    const card = view.container.querySelector('[data-download-preparation-card="prep-orbit-test-1"]');
    assert.equal(card, null);
  });
  assert.equal(attempt, 2);
  assert.equal(successCalls, 1);
});

test("Fix 5c: stale-context guard clears preparing card without leaking error", async () => {
  let preps: DesktopPendingDownloadPreparation[] = [];
  let stale = false;
  let errorNotices = 0;
  let resolveExec: ((ok: boolean) => void) | null = null;

  const promise = runDedicatedDownloadPreparation({
    prepId: "prep-dem-stale-1",
    title: "COP30",
    count: 1,
    outputRoot: "C:\\EOStage\\DEM",
    resourceId: "dem.cop30.v1",
    snapshotBaselineTaskIds: () => [],
    setPendingPreparations: (updater) => {
      preps = updater(preps);
    },
    setDownloadBusy: () => {},
    clearLastTriggerError: () => {},
    getLastTriggerError: () => "stale failure",
    fallbackErrorText: "操作失败",
    formatError: (e) => String(e),
    resolveAccountAction: () => ({}),
    execute: () =>
      new Promise<boolean>((resolve) => {
        resolveExec = resolve;
      }),
    isMounted: () => true,
    isStaleContext: () => stale,
    onSuccess: () => {},
    onErrorNotice: () => {
      errorNotices += 1;
    },
  });

  assert.equal(preps.length, 1);
  assert.equal(preps[0].status, "preparing");
  stale = true;
  resolveExec?.(false);
  const result = await promise;
  assert.equal(result, false);
  assert.equal(preps.length, 0);
  assert.equal(errorNotices, 0);
});

// ============================================================================
// Fix 6: Local Dragged-In Layers Never Labeled as "GEE 图层"
// ============================================================================

test("Fix 6a: local KML/GeoTIFF layer shows neutral Map Layers pill and Local File badge across zh-CN/en/ja, never GEE Layers", async () => {
  pushGeeMapLayer(
    {
      id: "local-kml-1",
      title: "study_area.kml",
      datasetId: "local_gis",
      operation: "local_vector",
      sourceKind: "local_vector",
      localPath: "C:\\data\\study_area.kml",
      bbox: [120.0, 30.0, 121.0, 31.0],
      visMin: 0,
      visMax: 1,
      palette: [],
      unit: "",
    },
    false,
    "manual",
  );

  const locales: Array<{
    locale: "zh-CN" | "en" | "ja";
    expectedPill: string;
    forbiddenPill: string;
    expectedBadge: string;
    expectedCollapseAria: string;
  }> = [
    {
      locale: "zh-CN",
      expectedPill: "地图图层 (1)",
      forbiddenPill: "GEE 图层",
      expectedBadge: "本地文件",
      expectedCollapseAria: "收起地图图层栈",
    },
    {
      locale: "en",
      expectedPill: "Map Layers (1)",
      forbiddenPill: "GEE Layers",
      expectedBadge: "Local File",
      expectedCollapseAria: "Collapse map layer stack",
    },
    {
      locale: "ja",
      expectedPill: "マップレイヤー (1)",
      forbiddenPill: "GEE レイヤー",
      expectedBadge: "ローカルファイル",
      expectedCollapseAria: "マップレイヤースタックを折りたたむ",
    },
  ];

  for (const cfg of locales) {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, cfg.locale);
    const view = render(
      <I18nProvider>
        <GeeLayerStackHud workspaceId="manual" />
      </I18nProvider>,
    );

    // Expanded panel shows Local File badge and neutral collapse aria-label
    const badge = view.getByTestId("gee-layer-source-badge-local-kml-1");
    assert.equal(badge.textContent?.trim(), cfg.expectedBadge);
    const collapseBtn = view.getByLabelText(cfg.expectedCollapseAria);
    fireEvent.click(collapseBtn);

    // Collapsed HUD pill must show neutral Map Layers label, NEVER GEE Layers
    const pill = view.getByTestId("gee-layer-stack-pill");
    assert.ok((pill.textContent || "").includes(cfg.expectedPill));
    assert.equal((pill.textContent || "").includes(cfg.forbiddenPill), false);
    view.unmount();
  }
});

test("Fix 6b: mixed local + GEE layer stack uses neutral pill with distinct Local File and GEE Cloud badges, while pure GEE stack preserves GEE label", () => {
  pushGeeMapLayer(
    {
      id: "gee-ndvi-1",
      title: "Sentinel-2 NDVI",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "ndvi",
      sourceKind: "gee",
      bbox: [120.0, 30.0, 121.0, 31.0],
      tileUrlTemplate: "https://example.invalid/{z}/{x}/{y}",
      visMin: -1,
      visMax: 1,
      palette: ["#ffffff", "#00ff00"],
      unit: "NDVI",
    },
    false,
    "manual",
  );

  // Pure GEE stack
  const geeOnlyView = render(
    <I18nProvider>
      <GeeLayerStackHud workspaceId="manual" />
    </I18nProvider>,
  );
  assert.equal(
    geeOnlyView.getByTestId("gee-layer-source-badge-gee-ndvi-1").textContent?.trim(),
    "GEE 云端",
  );
  fireEvent.click(geeOnlyView.getByLabelText("收起 GEE 图层栈"));
  assert.ok((geeOnlyView.getByTestId("gee-layer-stack-pill").textContent || "").includes("GEE 图层 (1)"));
  geeOnlyView.unmount();

  // Add local GeoTIFF -> mixed stack must switch to neutral Map Layers (2)
  pushGeeMapLayer(
    {
      id: "local-tif-1",
      title: "dem_clip.tif",
      datasetId: "local_gis",
      operation: "local_raster",
      sourceKind: "local_raster",
      localPath: "C:\\data\\dem_clip.tif",
      bbox: [120.0, 30.0, 121.0, 31.0],
      visMin: 0,
      visMax: 1000,
      palette: [],
      unit: "m",
    },
    false,
    "manual",
  );

  const mixedView = render(
    <I18nProvider>
      <GeeLayerStackHud workspaceId="manual" />
    </I18nProvider>,
  );
  assert.equal(
    mixedView.getByTestId("gee-layer-source-badge-local-tif-1").textContent?.trim(),
    "本地文件",
  );
  assert.equal(
    mixedView.getByTestId("gee-layer-source-badge-gee-ndvi-1").textContent?.trim(),
    "GEE 云端",
  );
  fireEvent.click(mixedView.getByLabelText("收起地图图层栈"));
  const pillText = mixedView.getByTestId("gee-layer-stack-pill").textContent || "";
  assert.ok(pillText.includes("地图图层 (2)"));
  assert.equal(pillText.includes("GEE 图层"), false);
});

// ============================================================================
// Fix 7: Full DEM Dataset Vertical-Datum Matrix & Local Datum Inference Audit
// ============================================================================

test("Fix 7a: full 13-dataset DEM vertical-datum matrix has zero contradictory geoid labels or redundant checkboxes", () => {
  const matrix: Array<{
    dataset: string;
    expectedGeoid: "EGM2008" | "EGM96" | null;
    isNativeEllipsoid: boolean;
  }> = [
    { dataset: "COP30", expectedGeoid: "EGM2008", isNativeEllipsoid: false },
    { dataset: "COP90", expectedGeoid: "EGM2008", isNativeEllipsoid: false },
    { dataset: "FABDEM", expectedGeoid: "EGM2008", isNativeEllipsoid: false },
    { dataset: "GEM15_DTM", expectedGeoid: "EGM96", isNativeEllipsoid: false },
    { dataset: "GEM15_DSM", expectedGeoid: "EGM96", isNativeEllipsoid: false },
    { dataset: "SRTM_GL1", expectedGeoid: "EGM96", isNativeEllipsoid: false },
    { dataset: "SRTM_GL3", expectedGeoid: "EGM96", isNativeEllipsoid: false },
    { dataset: "NASADEM", expectedGeoid: "EGM96", isNativeEllipsoid: false },
    { dataset: "AW3D30", expectedGeoid: "EGM96", isNativeEllipsoid: false },
    { dataset: "ASTER_GDEM_V3", expectedGeoid: "EGM96", isNativeEllipsoid: false },
    { dataset: "NISAR_DEM", expectedGeoid: null, isNativeEllipsoid: true },
    { dataset: "SRTM_GL1_ELLIPSOIDAL", expectedGeoid: null, isNativeEllipsoid: true },
    { dataset: "AW3D30_ELLIPSOIDAL", expectedGeoid: null, isNativeEllipsoid: true },
  ];

  for (const row of matrix) {
    const view = render(
      <I18nProvider>
        <ManualConditionsPanel {...demPanelProps({ demSource: row.dataset })} />
      </I18nProvider>,
    );
    const text = view.container.textContent || "";
    if (row.isNativeEllipsoid) {
      assert.ok(view.queryByTestId("dem-geoid-not-needed-badge") !== null, `${row.dataset} should show no-geoid badge`);
      assert.equal(view.queryByTestId("dem-toggle-wgs84-ellipsoid"), null, `${row.dataset} must omit ellipsoid checkbox`);
      assert.ok(view.queryByTestId("dem-already-wgs84-ellipsoid-info") !== null, `${row.dataset} should show read-only ellipsoid info`);
      assert.equal(text.includes("水准面模型：WGS84"), false, `${row.dataset} must never say geoid model WGS84`);
    } else {
      assert.equal(view.queryByTestId("dem-geoid-not-needed-badge"), null, `${row.dataset} should show geoid model`);
      assert.ok(view.queryByTestId("dem-toggle-wgs84-ellipsoid") !== null, `${row.dataset} should show ellipsoid checkbox`);
      assert.equal(view.queryByTestId("dem-already-wgs84-ellipsoid-info"), null, `${row.dataset} must not show native ellipsoid info`);
      assert.ok(text.includes(`水准面模型：${row.expectedGeoid}`), `${row.dataset} should display geoid ${row.expectedGeoid}`);
    }
    assert.ok(view.queryByTestId("dem-toggle-export-sarscape") !== null, `${row.dataset} should always keep SARscape export`);
    view.unmount();
  }
});

test("Fix 7b: resolveEffectiveDemSourceDatum accurately infers NISAR, ASTER, GEM-15, FABDEM, SRTM, AW3D30, and Copernicus local DEM files", () => {
  assert.deepEqual(resolveEffectiveDemSourceDatum("/data/nisar_dem_30m.tif", "auto"), {
    datum: "WGS84_ELLIPSOID",
    inferredByFallback: false,
  });
  assert.deepEqual(resolveEffectiveDemSourceDatum("/data/srtm_gl1_ellipsoidal.tif", "auto"), {
    datum: "WGS84_ELLIPSOID",
    inferredByFallback: false,
  });
  assert.deepEqual(resolveEffectiveDemSourceDatum("/data/ASTGTMV003_N30E120_dem.tif", "auto"), {
    datum: "EGM96",
    inferredByFallback: false,
  });
  assert.deepEqual(resolveEffectiveDemSourceDatum("/data/aster_gdem_v3_N30E120.tif", "auto"), {
    datum: "EGM96",
    inferredByFallback: false,
  });
  assert.deepEqual(resolveEffectiveDemSourceDatum("/data/gem15_dtm_clip.tif", "auto"), {
    datum: "EGM96",
    inferredByFallback: false,
  });
  assert.deepEqual(resolveEffectiveDemSourceDatum("/data/fabdem_N30E120.tif", "auto"), {
    datum: "EGM2008",
    inferredByFallback: false,
  });
  assert.deepEqual(resolveEffectiveDemSourceDatum("/data/cop90_mosaic.tif", "auto"), {
    datum: "EGM2008",
    inferredByFallback: false,
  });
});

// ============================================================================
// Carbon R1 Audit Regression Tests (P1-1..P1-4, P2-1..P2-2)
// ============================================================================

test("R1 P1-1: DEM outer task badge transitions downloading -> converting on real backend active_progress and preserves local dem_convert", () => {
  const baseSummary = {
    task_id: "dem-online-1",
    batch_id: "",
    provider_id: "COPERNICUS_AWS_COG",
    dataset_id: "dem.cop30.v1",
    concurrency: 1,
    task_type: null,
    created_at: "2026-12-25T00:00:00Z",
    status: "running" as const,
    revision: 1,
    updated_at: "2026-12-25T00:00:05Z",
    selected_count: 1,
    delivery_requested_count: 1,
    delivery_rejected_count: 0,
    checked_count: 1,
    active_count: 1,
    paused_count: 0,
    queued_count: 0,
    completed_count: 0,
    failed_count: 0,
    skipped_count: 0,
    cancelled_count: 0,
    terminal_bytes: 0,
    active_bytes: 0,
    other_bytes: 0,
    transferred_bytes: 0,
    total_bytes: null,
    source_total_bytes: null,
    network_bytes_received: 12_500_000,
    bytes_per_second: 2_500_000,
    active_progress: { without_progress: 0, transferring: 1, idle: 0, waiting: 0 },
    operation: {
      operation_id: "op-1",
      kind: "dem",
      phase: "download",
      region_id: "r1",
      approved_worker_operation: "dem_download",
      source_provider: "COPERNICUS_AWS_COG",
      convert: true,
    },
  };

  // 1. Online DEM downloading tiles -> must show 下载中 (converting=false)
  const downloadingTask = mapStoreTaskSummaryToApplicationTask(baseSummary);
  assert.equal(downloadingTask.approved_worker_operation, "dem_download");
  assert.equal(downloadingTask.dem_convert_enabled, true);
  assert.equal(isDemTaskConvertingPhase(downloadingTask), false);

  // 1b. R2-P1-1: Fast <1s tile download warmup OR Tile 2 BodyStarted boundary
  // (network_bytes_received > 0, bps == 0, active_progress.idle == 1, post_processing == false)
  // MUST stay 下载中 and NEVER flicker to 转换中!
  const fastTileWarmupTask = mapStoreTaskSummaryToApplicationTask({
    ...baseSummary,
    bytes_per_second: 0,
    active_progress: { without_progress: 0, transferring: 0, idle: 1, waiting: 0 },
  });
  assert.equal(isDemTaskConvertingPhase(fastTileWarmupTask), false);

  const multiTileBoundaryTask = mapStoreTaskSummaryToApplicationTask({
    ...baseSummary,
    bytes_per_second: 0,
    active_progress: {
      without_progress: 0,
      transferring: 0,
      idle: 1,
      waiting: 0,
      post_processing: false,
    },
  });
  assert.equal(isDemTaskConvertingPhase(multiTileBoundaryTask), false);

  // 2. Online DEM transitions to post-processing ONLY when backend explicitly
  // signals active_progress.post_processing === true -> 转换中
  const convertingTask = mapStoreTaskSummaryToApplicationTask({
    ...baseSummary,
    bytes_per_second: 0,
    active_progress: {
      without_progress: 0,
      transferring: 0,
      idle: 1,
      waiting: 0,
      post_processing: true,
    },
  });
  assert.equal(isDemTaskConvertingPhase(convertingTask), true);

  // 3. Raw-only online DEM (convert: false) -> always stays 下载中 even at 0 speed
  const rawOnlyTask = mapStoreTaskSummaryToApplicationTask({
    ...baseSummary,
    bytes_per_second: 0,
    active_progress: {
      without_progress: 0,
      transferring: 0,
      idle: 1,
      waiting: 0,
      post_processing: false,
    },
    operation: { ...baseSummary.operation, convert: false },
  });
  assert.equal(isDemTaskConvertingPhase(rawOnlyTask), false);

  const rawOnlyAntimeridianTask = mapStoreTaskSummaryToApplicationTask({
    ...baseSummary,
    bytes_per_second: 0,
    active_progress: {
      without_progress: 0,
      transferring: 0,
      idle: 1,
      waiting: 0,
      post_processing: true,
    },
    operation: { ...baseSummary.operation, convert: false },
  });
  assert.equal(isDemTaskConvertingPhase(rawOnlyAntimeridianTask), false);

  // 4. Pure local DEM conversion (approved_worker_operation === 'dem_convert') -> ALWAYS 转换中
  const localConvertTask = mapStoreTaskSummaryToApplicationTask({
    ...baseSummary,
    task_id: "dem-local-1",
    network_bytes_received: null,
    bytes_per_second: 0,
    active_progress: { without_progress: 1, transferring: 0, idle: 0, waiting: 0 },
    operation: {
      ...baseSummary.operation,
      phase: "execute",
      approved_worker_operation: "dem_convert",
      convert: true,
    },
  });
  assert.equal(localConvertTask.approved_worker_operation, "dem_convert");
  assert.equal(isDemTaskConvertingPhase(localConvertTask), true);

  // Verify rendered StatusBadge text for both phases
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const dlBadge = render(
    <I18nProvider>
      <StatusBadge status={downloadingTask.status} category={downloadingTask.category} converting={isDemTaskConvertingPhase(downloadingTask)} />
    </I18nProvider>,
  );
  assert.ok((dlBadge.container.textContent || "").includes("下载中"));
  dlBadge.unmount();

  const convBadge = render(
    <I18nProvider>
      <StatusBadge status={convertingTask.status} category={convertingTask.category} converting={isDemTaskConvertingPhase(convertingTask)} />
    </I18nProvider>,
  );
  assert.ok((convBadge.container.textContent || "").includes("转换中"));
  convBadge.unmount();

  const localBadge = render(
    <I18nProvider>
      <StatusBadge status={localConvertTask.status} category={localConvertTask.category} converting={isDemTaskConvertingPhase(localConvertTask)} />
    </I18nProvider>,
  );
  assert.ok((localBadge.container.textContent || "").includes("转换中"));
  localBadge.unmount();
});

test("R2 P1-1: taskOverviewParser and coreRestoreProjection preserve active_progress.post_processing end-to-end", () => {
  const rawSummary = {
    task_id: "dem-wire-1",
    batch_id: "batch-wire-1",
    provider_id: "COPERNICUS_AWS_COG",
    dataset_id: "dem.cop30.v1",
    concurrency: 1,
    task_type: null,
    created_at: "2026-12-25T00:00:00Z",
    status: "running",
    revision: 2,
    updated_at: "2026-12-25T00:00:10Z",
    selected_count: 1,
    delivery_requested_count: 1,
    delivery_rejected_count: 0,
    checked_count: 1,
    active_count: 1,
    paused_count: 0,
    queued_count: 0,
    completed_count: 0,
    failed_count: 0,
    skipped_count: 0,
    cancelled_count: 0,
    terminal_bytes: 0,
    active_bytes: 0,
    other_bytes: 0,
    transferred_bytes: 0,
    total_bytes: null,
    source_total_bytes: null,
    network_bytes_received: 8_000_000,
    bytes_per_second: 0,
    transfer_active_millis: 1200,
    active_item: null,
    active_progress: {
      without_progress: 0,
      transferring: 0,
      idle: 1,
      waiting: 0,
      post_processing: true,
    },
    output_root: "/tmp/dem",
    layout: "direct",
    operation: {
      operation_id: "op-wire-1",
      kind: "dem",
      phase: "download",
      region_id: "r1",
      approved_worker_operation: "dem_download",
      source_provider: "COPERNICUS_AWS_COG",
      input_path: null,
      source_vertical_datum: "EGM2008",
      convert: true,
      bbox: [120.0, 30.0, 121.0, 31.0],
    },
    source_task_id: null,
    auxiliary_kind: null,
    actionable: true,
  };

  const parsedOverview = parseStoreTaskSummary(rawSummary);
  assert.equal(parsedOverview.active_progress?.post_processing, true);
  const mapped = mapStoreTaskSummaryToApplicationTask(parsedOverview);
  assert.equal(isDemTaskConvertingPhase(mapped), true);

  const parsedCore = parseCoreTaskSummary(rawSummary);
  assert.ok(parsedCore !== null, "coreRestoreProjection must accept active_progress.post_processing");
  assert.equal(parsedCore?.active_progress?.post_processing, true);
});

test("R1 P1-2: deferred runtime-component prompt clears optimistic prep card without red failure card or danger toast", async () => {
  let preparations: DesktopPendingDownloadPreparation[] = [];
  let errorToastCount = 0;
  let successCount = 0;
  let busy = false;

  const ok = await runDedicatedDownloadPreparation({
    prepId: "prep-dem-deferred-1",
    title: "Copernicus GLO-30",
    count: 1,
    outputRoot: "/tmp/dem",
    resourceId: "dem.cop30.v1",
    snapshotBaselineTaskIds: () => [],
    setPendingPreparations: (updater) => {
      preparations = updater(preparations);
    },
    setDownloadBusy: (next) => {
      busy = next;
    },
    clearLastTriggerError: () => {},
    getLastTriggerError: () => null,
    fallbackErrorText: "操作失败",
    formatError: (e) => String(e),
    resolveAccountAction: () => ({}),
    execute: async () => "deferred",
    isMounted: () => true,
    isStaleContext: () => false,
    onSuccess: () => {
      successCount += 1;
    },
    onErrorNotice: () => {
      errorToastCount += 1;
    },
  });

  assert.equal(ok, false);
  assert.equal(busy, false);
  assert.equal(preparations.length, 0, "optimistic prep card must be cleanly dismissed when prompt modal takes over");
  assert.equal(errorToastCount, 0, "danger toast must NOT fire when prompt modal takes over");
  assert.equal(successCount, 0);
});

test("R1 P1-3: RuntimeComponentPromptModal cancel during registry fetch does not send unscoped null cancel", async () => {
  let resolveRegistry: ((value: ExtensionRegistryReport) => void) | null = null;
  const pendingRegistry = new Promise<ExtensionRegistryReport>((resolve) => {
    resolveRegistry = resolve;
  });
  const cancelCalls: Array<string | undefined> = [];

  const view = render(
    <I18nProvider>
      <RuntimeComponentPromptModal
        open={true}
        missingComponents={["native-gis-runtime"]}
        reason="dem_download_convert"
        onClose={() => {}}
        fetchRegistryOverride={() => pendingRegistry}
        getRuntimeComponentsOverride={async () => mockRuntimeComponentsReport}
        installComponentOverride={async () => ({
          ok: true,
          component_id: "native-gis-runtime",
          version: "1.2.0",
          install_path: "runtime/gis",
          sha256: "a".repeat(64),
          detail: "ok",
        })}
        cancelInstallOverride={async (compId) => {
          cancelCalls.push(compId);
          return { ok: true, cancelled: false, cancelled_count: 0 };
        }}
      />
    </I18nProvider>,
  );

  const installBtn = view.getByTestId("runtime-prompt-install-btn");
  fireEvent.click(installBtn);

  const cancelBtn = await waitFor(() => view.getByTestId("runtime-prompt-cancel-install-btn"));
  fireEvent.click(cancelBtn);

  await waitFor(() => {
    assert.equal(view.queryByTestId("runtime-prompt-cancel-install-btn"), null);
  });
  assert.equal(cancelCalls.length, 0, "cancelling during registry fetch must NOT send unscoped null cancel");
  resolveRegistry?.(mockRegistryReport);
});

test("R1 P1-4: basename-only datum inference never treats horizontal WGS84 or parent folders as vertical WGS84_ELLIPSOID", () => {
  // Horizontal CRS 'WGS84' in filename must NOT override EGM2008
  assert.deepEqual(resolveEffectiveDemSourceDatum("COP30_EGM2008_WGS84.tif", "auto"), {
    datum: "EGM2008",
    inferredByFallback: false,
  });
  assert.equal(standaloneDemSourceDatum("COP30_EGM2008_WGS84.tif", "LOCAL_DEM", "auto"), "EGM2008");

  // Parent folder 'D:\WGS84\' must NOT poison basename 'srtm.tif'
  assert.deepEqual(resolveEffectiveDemSourceDatum("D:\\WGS84\\srtm.tif", "auto"), {
    datum: "EGM96",
    inferredByFallback: false,
  });
  assert.equal(standaloneDemSourceDatum("D:\\WGS84\\srtm.tif", "LOCAL_DEM", "auto"), "EGM96");

  // Explicit ellipsoid / NISAR_DEM / GEM15 / ASTGTMV003 markers stay synced
  assert.equal(standaloneDemSourceDatum("/data/NISAR_DEM_tile.tif", "LOCAL_DEM", "auto"), "WGS84_ELLIPSOID");
  assert.equal(standaloneDemSourceDatum("/data/gem_15_tile.tif", "LOCAL_DEM", "auto"), "EGM96");
  assert.equal(standaloneDemSourceDatum("/data/GEM15_DTM.tif", "LOCAL_DEM", "auto"), "EGM96");
  assert.equal(standaloneDemSourceDatum("/data/ASTGTMV003_N30E104_dem.tif", "LOCAL_DEM", "auto"), "EGM96");
  assert.deepEqual(resolveEffectiveDemSourceDatum("/data/custom_wgs84_ellipsoid.tif", "auto"), {
    datum: "WGS84_ELLIPSOID",
    inferredByFallback: false,
  });
});

test("R1 P2-1: mirror registry cache is keyed by mirror URL and ignores mismatched mirror", () => {
  window.localStorage.setItem(
    RUNTIME_REGISTRY_REPORT_CACHE_KEY,
    JSON.stringify({
      mirrorUrl: "https://mirror-a.example/registry.json",
      cachedAtMs: Date.now(),
      report: mockRegistryReport,
    }),
  );
  assert.equal(loadCachedRuntimeRegistryReport("https://mirror-b.example/registry.json"), null);
  const matched = loadCachedRuntimeRegistryReport("https://mirror-a.example/registry.json");
  assert.ok(matched !== null);
  assert.equal(matched?.entries.length, mockRegistryReport.entries.length);
});

test("R1 P2-2: geo-vector local layers carry sourceKind local_vector and never display as GEE 云端", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const pushed = pushGeoVectorLayerToMap(
    {
      job_id: "local-vec-1",
      target_profile: "geo_vector",
      wgs84_bbox: [103.5, 30.2, 104.5, 31.2],
      features_geojson_4326: {
        type: "FeatureCollection",
        features: [
          {
            type: "Feature",
            geometry: { type: "Point", coordinates: [104.0, 30.7] },
            properties: {},
          },
        ],
      },
    } as any,
    "本地边界矢量",
    "manual",
  );
  assert.equal(pushed, true);

  const view = render(
    <I18nProvider>
      <GeeLayerStackHud workspaceId="manual" />
    </I18nProvider>,
  );
  const text = view.container.textContent || "";
  assert.equal(text.includes("GEE 云端"), false, "geo-vector local layer must NEVER display as GEE 云端");
  assert.ok(text.includes("本地矢量") || text.includes("本地"), `expected local label, got: ${text}`);
});

test("Visual QA R1 P1-1: component queue/dequeue/cancel/complete/fail banners show localized display names across zh-CN/en/ja and never raw IDs", async () => {
  const localeCases: Array<{
    locale: "zh-CN" | "en" | "ja";
    nativeGisName: string;
    egm96Name: string;
    egm2008Name: string;
  }> = [
    {
      locale: "zh-CN",
      nativeGisName: "Native GIS 高级地理信息引擎",
      egm96Name: "EGM96 大地水准面高程基准数据",
      egm2008Name: "EGM2008 2.5分高精度全球大地水准面",
    },
    {
      locale: "en",
      nativeGisName: "Native GIS Engine",
      egm96Name: "EGM96 Geoid Vertical Datum Grid",
      egm2008Name: "EGM2008 2.5' Global High-Precision Geoid Grid",
    },
    {
      locale: "ja",
      nativeGisName: "Native GIS エンジン",
      egm96Name: "EGM96 ジオイド鉛直基準グリッド",
      egm2008Name: "EGM2008 2.5分高精度グローバルジオイド",
    },
  ];

  const assertNoRawIds = (text: string, stage: string) => {
    assert.equal(text.includes("vertical-grid-egm96"), false, `${stage} leaked vertical-grid-egm96: ${text}`);
    assert.equal(text.includes("vertical-grid-egm2008"), false, `${stage} leaked vertical-grid-egm2008: ${text}`);
    assert.equal(text.includes("native-gis-runtime"), false, `${stage} leaked native-gis-runtime: ${text}`);
  };

  for (const cfg of localeCases) {
    cleanup();
    clearRuntimeRegistryReportCacheForTests();
    window.localStorage.setItem(LOCALE_STORAGE_KEY, cfg.locale);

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
          installRuntimeComponentOverride={(req: RuntimeComponentInstallRequest) =>
            new Promise<RuntimeComponentInstallResult>((resolve, reject) => {
              resolvers.set(req.component_id, { resolve, reject });
            })
          }
          cancelRuntimeComponentInstallOverride={async (componentId) => {
            if (componentId) {
              resolvers.get(componentId)?.reject({
                code: "E_COMPONENT_INSTALL_CANCELLED",
                context: "E_COMPONENT_INSTALL_CANCELLED",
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

    // 1. Start native-gis-runtime, then enqueue egm96 (#1) -> enqueued banner uses localized name
    fireEvent.click(view.getByTestId("mirror-install-btn-native-gis-runtime"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("cancel-install-btn-native-gis-runtime") !== null);
    });

    fireEvent.click(view.getByTestId("mirror-install-btn-vertical-grid-egm96"));
    await waitFor(() => {
      const banner = view.getByTestId("runtime-install-banner").textContent || "";
      assert.ok(banner.includes(cfg.egm96Name), `[${cfg.locale}] enqueued banner missing ${cfg.egm96Name}: ${banner}`);
      assert.ok(banner.includes("#1"), `[${cfg.locale}] enqueued banner missing #1: ${banner}`);
      assertNoRawIds(banner, `${cfg.locale} enqueued #1`);
    });

    // 2. Enqueue egm2008 (#2) and remove it -> dequeued banner uses localized name
    fireEvent.click(view.getByTestId("mirror-install-btn-vertical-grid-egm2008"));
    await waitFor(() => {
      const banner = view.getByTestId("runtime-install-banner").textContent || "";
      assert.ok(banner.includes(cfg.egm2008Name), `[${cfg.locale}] enqueued #2 banner missing ${cfg.egm2008Name}: ${banner}`);
      assertNoRawIds(banner, `${cfg.locale} enqueued #2`);
    });

    fireEvent.click(view.getByTestId("remove-queued-install-btn-vertical-grid-egm2008"));
    await waitFor(() => {
      const banner = view.getByTestId("runtime-install-banner").textContent || "";
      assert.ok(banner.includes(cfg.egm2008Name), `[${cfg.locale}] dequeued banner missing ${cfg.egm2008Name}: ${banner}`);
      assertNoRawIds(banner, `${cfg.locale} dequeued`);
    });

    // 3. Cancel active native-gis-runtime -> cancelled banner uses localized name
    fireEvent.click(view.getByTestId("cancel-install-btn-native-gis-runtime"));
    await waitFor(() => {
      const banner = view.getByTestId("runtime-install-banner").textContent || "";
      assert.ok(banner.includes(cfg.nativeGisName), `[${cfg.locale}] cancelled banner missing ${cfg.nativeGisName}: ${banner}`);
      assertNoRawIds(banner, `${cfg.locale} cancelled`);
      assert.ok(view.queryByTestId("cancel-install-btn-vertical-grid-egm96") !== null);
    });

    // 4. Complete egm96 -> success banner uses localized name
    resolvers.get("vertical-grid-egm96")?.resolve({
      ok: true,
      component_id: "vertical-grid-egm96",
      version: "1.0.0",
      sha256: "b".repeat(64),
      bytes_installed: 2_700_000,
      install_path: "runtime/vertical-grids",
      status: "ready",
      detail: "verified",
    });
    await waitFor(() => {
      const banner = view.getByTestId("runtime-install-banner").textContent || "";
      assert.ok(banner.includes(cfg.egm96Name), `[${cfg.locale}] completed banner missing ${cfg.egm96Name}: ${banner}`);
      assertNoRawIds(banner, `${cfg.locale} completed`);
    });

    // 5. Fail egm2008 (even if backend error mentions raw id) -> failed banner uses localized name and strips raw id
    fireEvent.click(view.getByTestId("mirror-install-btn-vertical-grid-egm2008"));
    await waitFor(() => {
      assert.ok(resolvers.has("vertical-grid-egm2008"));
    });
    resolvers.get("vertical-grid-egm2008")?.reject(
      new Error("network timeout for vertical-grid-egm2008"),
    );
    await waitFor(() => {
      const banner = view.getByTestId("runtime-install-banner").textContent || "";
      assert.ok(banner.includes(cfg.egm2008Name), `[${cfg.locale}] failed banner missing ${cfg.egm2008Name}: ${banner}`);
      assertNoRawIds(banner, `${cfg.locale} failed`);
    });

    view.unmount();
  }
});

test("Codex P2: remounted RuntimeToolsSettingsSection receives completion/error banners and refreshes installed badges when shared installs finish", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");

  const installedIds = new Set<string>();
  const resolvers = new Map<
    string,
    {
      resolve: (res: RuntimeComponentInstallResult) => void;
      reject: (err: unknown) => void;
    }
  >();

  let panelAFetchCount = 0;
  let panelBFetchCount = 0;

  const buildReport = (): RuntimeComponentsReport => ({
    ...mockRuntimeComponentsReport,
    components: mockRuntimeComponentsReport.components.map((comp) =>
      installedIds.has(comp.id)
        ? {
            ...comp,
            status: "ready",
            version: "1.2.0",
            total_bytes: 12_345_678,
            detail: "installed",
            can_uninstall: true,
          }
        : comp,
    ),
  });

  const sharedInstaller = (req: RuntimeComponentInstallRequest) =>
    new Promise<RuntimeComponentInstallResult>((resolve, reject) => {
      resolvers.set(req.component_id, { resolve, reject });
    });

  // 1. Mount panel A and start installing native-gis-runtime
  const panelA = render(
    <I18nProvider>
      <RuntimeToolsSettingsSection
        fetchRegistryOverride={async () => mockRegistryReport}
        getRuntimeComponentsOverride={async () => {
          panelAFetchCount += 1;
          return buildReport();
        }}
        installRuntimeComponentOverride={sharedInstaller}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(panelA.queryByTestId("mirror-install-btn-native-gis-runtime") !== null);
  });
  fireEvent.click(panelA.getByTestId("mirror-install-btn-native-gis-runtime"));
  await waitFor(() => {
    assert.ok(panelA.queryByTestId("cancel-install-btn-native-gis-runtime") !== null);
  });

  // 2. Unmount panel A (user switches settings category while install runs)
  const panelAFetchesBeforeUnmount = panelAFetchCount;
  panelA.unmount();

  // 3. Remount panel B while native-gis-runtime is still installing, and queue egm96 + egm2008 from panel B
  const panelB = render(
    <I18nProvider>
      <RuntimeToolsSettingsSection
        fetchRegistryOverride={async () => mockRegistryReport}
        getRuntimeComponentsOverride={async () => {
          panelBFetchCount += 1;
          return buildReport();
        }}
        installRuntimeComponentOverride={sharedInstaller}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(panelB.queryByTestId("cancel-install-btn-native-gis-runtime") !== null);
    assert.ok(panelB.queryByTestId("mirror-install-btn-vertical-grid-egm96") !== null);
    assert.ok(panelB.queryByTestId("mirror-install-btn-vertical-grid-egm2008") !== null);
  });
  const panelBFetchesAfterMount = panelBFetchCount;

  fireEvent.click(panelB.getByTestId("mirror-install-btn-vertical-grid-egm96"));
  fireEvent.click(panelB.getByTestId("mirror-install-btn-vertical-grid-egm2008"));
  await waitFor(() => {
    assert.ok(panelB.queryByTestId("remove-queued-install-btn-vertical-grid-egm96") !== null);
    assert.ok(panelB.queryByTestId("remove-queued-install-btn-vertical-grid-egm2008") !== null);
  });

  // 4. Complete native-gis-runtime -> panel B (NOT unmounted panel A) must refresh and show localized completion banner
  installedIds.add("native-gis-runtime");
  resolvers.get("native-gis-runtime")?.resolve({
    ok: true,
    component_id: "native-gis-runtime",
    version: "1.2.0",
    sha256: "a".repeat(64),
    bytes_installed: 25_000_000,
    install_path: "runtime/gis",
    status: "ready",
    detail: "verified",
  });

  await waitFor(() => {
    assert.ok(panelBFetchCount > panelBFetchesAfterMount, "panel B must refresh runtime components after job 1 finishes");
    const banner = panelB.getByTestId("runtime-install-banner").textContent || "";
    assert.ok(banner.includes("Native GIS 高级地理信息引擎"), `panel B banner missing localized name: ${banner}`);
    assert.equal(banner.includes("native-gis-runtime"), false);
    assert.equal(
      panelB.getByTestId("runtime-status-badge-native-gis-runtime").textContent?.trim(),
      "已就绪",
      "installed native-gis-runtime badge must update to 已就绪 in panel B",
    );
    assert.ok(panelB.queryByTestId("cancel-install-btn-vertical-grid-egm96") !== null);
  });
  assert.equal(panelAFetchCount, panelAFetchesBeforeUnmount, "unmounted panel A must not refetch");

  // 5. Complete egm96 (queued from panel B while executing in panel A's runInstallQueue closure)
  const panelBFetchesBeforeJob2 = panelBFetchCount;
  installedIds.add("vertical-grid-egm96");
  resolvers.get("vertical-grid-egm96")?.resolve({
    ok: true,
    component_id: "vertical-grid-egm96",
    version: "1.0.0",
    sha256: "b".repeat(64),
    bytes_installed: 2_700_000,
    install_path: "runtime/vertical-grids",
    status: "ready",
    detail: "verified",
  });

  await waitFor(() => {
    assert.ok(panelBFetchCount > panelBFetchesBeforeJob2, "panel B must refresh runtime components after job 2 finishes");
    const banner = panelB.getByTestId("runtime-install-banner").textContent || "";
    assert.ok(banner.includes("EGM96 大地水准面高程基准数据"), `panel B banner missing egm96 localized name: ${banner}`);
    assert.equal(banner.includes("vertical-grid-egm96"), false);
    assert.equal(
      panelB.getByTestId("runtime-status-badge-vertical-grid-egm96").textContent?.trim(),
      "已就绪",
      "installed egm96 badge must update from 未安装 to 已就绪 in panel B",
    );
    assert.ok(panelB.queryByTestId("cancel-install-btn-vertical-grid-egm2008") !== null);
  });

  // 6. Fail egm2008 -> panel B must display localized error banner and refresh
  const panelBFetchesBeforeJob3 = panelBFetchCount;
  resolvers.get("vertical-grid-egm2008")?.reject(
    new Error("checksum mismatch for vertical-grid-egm2008"),
  );

  await waitFor(() => {
    assert.ok(panelBFetchCount > panelBFetchesBeforeJob3, "panel B must refresh runtime components after job 3 fails");
    const banner = panelB.getByTestId("runtime-install-banner").textContent || "";
    assert.ok(banner.includes("EGM2008 2.5分高精度全球大地水准面"), `panel B error banner missing localized name: ${banner}`);
    assert.equal(banner.includes("vertical-grid-egm2008"), false);
    assert.equal(panelB.queryByTestId("cancel-install-btn-vertical-grid-egm2008"), null);
  });

  panelB.unmount();

  // 7. Remount panel C after all banners were already acknowledged -> no stale banner re-displayed
  const panelC = render(
    <I18nProvider>
      <RuntimeToolsSettingsSection
        fetchRegistryOverride={async () => mockRegistryReport}
        getRuntimeComponentsOverride={async () => buildReport()}
        installRuntimeComponentOverride={sharedInstaller}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(panelC.queryByTestId("mirror-install-btn-vertical-grid-egm2008") !== null);
  });
  assert.equal(panelC.queryByTestId("runtime-install-banner"), null);
  panelC.unmount();
});
