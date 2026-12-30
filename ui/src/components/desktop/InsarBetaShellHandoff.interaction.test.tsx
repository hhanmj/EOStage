import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { setCurrentLocale } from "@/i18n";
import type { SceneRow } from "@/lib/bridge";
import { setHyp3TestAdapter, type Hyp3TrackedJob } from "@/shell/api/hyp3";
import {
  setInsarProjectTestAdapterForTests,
  type InsarProjectInspection,
  type InsarSopRecipe,
} from "@/shell/api/insarProject";
import {
  setIfgManifestTestAdapterForTests,
  type IfgStackSummary,
} from "@/shell/api/ifgManifest";
import {
  INSAR_BETA_BANNER_DISMISSED_KEY,
  InsarProcessingPage,
} from "./InsarProcessingPage";
import { InsarWorkbenchTopbar } from "./InsarWorkbenchTopbar";
import { InsarAssetExplorer } from "./InsarAssetExplorer";
import { Hyp3JobsPanel } from "./Hyp3JobsPanel";
import { useHyp3BackgroundMonitor } from "@/lib/useHyp3BackgroundMonitor";

function makeBurstScene(id: string, dt: string): SceneRow {
  return {
    product_key: `ASF::SLC-BURST::${id}`,
    scene_id: `ASF::SLC-BURST::${id}`,
    platform: "SENTINEL-1A",
    product_type: "SLC",
    processing_level: "BURST",
    beam_mode: "IW",
    polarization: "VV",
    acquisition_datetime: dt,
    absolute_orbit: 50000,
    relative_orbit: 42,
    path: 42,
    frame: 120,
    orbit_direction: "ASCENDING",
    has_url: true,
  };
}

const sampleScenes: SceneRow[] = [
  makeBurstScene("S1_136231_IW2_20250101T022312_VV_7C85-BURST", "2025-01-01T02:23:12Z"),
  makeBurstScene("S1_136231_IW2_20250113T022312_VV_9912-BURST", "2025-01-13T02:23:12Z"),
];

function makeJob(id: string, status: "PENDING" | "RUNNING" | "SUCCEEDED" | "FAILED"): Hyp3TrackedJob {
  return {
    deployment: "basic",
    last_synced_at: "2026-12-29T00:00:00Z",
    local_project_name: "demo-batch",
    local_downloads: {},
    job: {
      job_id: id,
      job_type: "INSAR_ISCE_BURST",
      name: "demo-batch",
      status_code: status,
      job_parameters: {},
      files: [],
    },
  };
}

const sampleRecipes: InsarSopRecipe[] = [
  {
    recipe_id: "sop_01_local_dinsar",
    label_key: "panels.insarSop.sop01Label",
    description_key: "panels.insarSop.sop01Desc",
    default_l2_engine: "rust_local",
    allowed_l2_engines: [
      {
        engine: "rust_local",
        label_key: "panels.insarSop.engineRustLocal",
        support_state: "executable",
      },
    ],
    engine_support_state: "executable",
    nodes: [],
  },
  {
    recipe_id: "sop_02_local_sbas",
    label_key: "panels.insarSop.sop02Label",
    description_key: "panels.insarSop.sop02Desc",
    default_l2_engine: "rust_local",
    allowed_l2_engines: [
      {
        engine: "rust_local",
        label_key: "panels.insarSop.engineRustLocal",
        support_state: "executable",
      },
    ],
    engine_support_state: "executable",
    nodes: [],
  },
  {
    recipe_id: "sop_03_hyp3_mintpy_sbas",
    label_key: "panels.insarSop.sop03Label",
    description_key: "panels.insarSop.sop03Desc",
    default_l2_engine: "hyp3_cloud",
    allowed_l2_engines: [
      {
        engine: "hyp3_cloud",
        label_key: "panels.insarSop.engineHyp3Cloud",
        support_state: "executable",
      },
    ],
    engine_support_state: "executable",
    nodes: [],
  },
  {
    recipe_id: "sop_04_external_timeseries",
    label_key: "panels.insarSop.sop04Label",
    description_key: "panels.insarSop.sop04Desc",
    default_l2_engine: "external_ingest",
    allowed_l2_engines: [
      {
        engine: "external_ingest",
        label_key: "panels.insarSop.engineExternalIngest",
        support_state: "executable",
      },
    ],
    engine_support_state: "executable",
    nodes: [],
  },
];

test("default workbench mode displays Beta badge and persists dismissible notice across mode switches and remounts", async () => {
  setCurrentLocale("zh-CN");
  window.localStorage.removeItem(INSAR_BETA_BANNER_DISMISSED_KEY);
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "missing",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: [],
      active_downloads: [],
    }),
  });
  setInsarProjectTestAdapterForTests({
    listProjects: async () => [],
    inspectProject: async (): Promise<InsarProjectInspection> => {
      throw new Error("no project");
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
      }),
    );

    const badge = await waitFor(() => view.getByTestId("insar-header-beta-badge"));
    assert.ok(badge.textContent?.includes("Beta"));
    const banner = view.getByTestId("insar-beta-banner");
    assert.ok(banner.textContent?.includes("v0.2.0 Beta"));

    // Dismissing banner persists across workbench <-> classic_steps switches AND localStorage
    fireEvent.click(view.getByTestId("insar-beta-banner-dismiss-btn"));
    assert.ok(view.queryByTestId("insar-beta-banner") === null);
    assert.equal(window.localStorage.getItem(INSAR_BETA_BANNER_DISMISSED_KEY), "1");

    fireEvent.click(view.getByTestId("insar-mode-classic-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-header-beta-badge") !== null);
    });
    assert.ok(view.queryByTestId("insar-beta-banner") === null);

    fireEvent.click(view.getByTestId("insar-switch-to-workbench-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-standard-workbench") !== null);
    });
    assert.ok(view.queryByTestId("insar-beta-banner") === null);

    // Full unmount & remount preserves dismissal
    cleanup();
    const remounted = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
      }),
    );
    await waitFor(() => remounted.getByTestId("insar-header-beta-badge"));
    assert.ok(remounted.queryByTestId("insar-beta-banner") === null);
  } finally {
    window.localStorage.removeItem(INSAR_BETA_BANNER_DISMISSED_KEY);
    cleanup();
    setHyp3TestAdapter(null);
    setInsarProjectTestAdapterForTests(null);
  }
});

test("SOP recipe dropdown sorts HyP3 + MintPy first with clear readiness tier labels", async () => {
  setCurrentLocale("zh-CN");
  try {
    const view = render(
      React.createElement(InsarWorkbenchTopbar, {
        assetExplorerOpen: true,
        onToggleAssetExplorer: () => {},
        projects: [],
        activeProjectId: null,
        onSelectProject: () => {},
        onRequestCreateProject: () => {},
        availableRecipes: sampleRecipes,
        activeRecipeId: "sop_03_hyp3_mintpy_sbas",
        onSelectRecipe: () => {},
        activeL2Engine: "hyp3_cloud",
        viewMode: "workbench",
        onChangeViewMode: () => {},
        earthdataReady: true,
        creditsSummary: "500 cr",
        mintpyReady: true,
        mintpyLabel: "mintpy",
        assistantOpen: false,
        onToggleAssistant: () => {},
        onOpenAccountSettings: () => {},
      }),
    );

    fireEvent.click(view.getByTestId("insar-sop-select"));
    const options = view.getAllByRole("option");
    assert.equal(options.length, 4);
    assert.ok(options[0].textContent?.includes("SOP-03"));
    assert.ok(options[0].textContent?.includes("推荐"));
    assert.ok(options[0].textContent?.includes("Beta"));
    assert.ok(options[1].textContent?.includes("SOP-01"));
    assert.ok(options[1].textContent?.includes("实验性"));
    assert.ok(options[2].textContent?.includes("SOP-02"));
    assert.ok(options[2].textContent?.includes("实验性"));
    assert.ok(options[3].textContent?.includes("SOP-04"));
    assert.ok(options[3].textContent?.includes("进阶"));
  } finally {
    cleanup();
  }
});

test("focusTabRequest with stagedScenes switches workbench to classic_steps pairing composer, and toggling back keeps staged banner", async () => {
  setCurrentLocale("zh-CN");
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "missing",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: [],
      active_downloads: [],
    }),
  });
  setInsarProjectTestAdapterForTests({
    listProjects: async () => [],
    inspectProject: async (): Promise<InsarProjectInspection> => {
      throw new Error("no project");
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: sampleScenes,
        initialViewMode: "workbench",
        focusTabRequest: null,
        onOpenAccountSettings: () => {},
      }),
    );

    // Starts in workbench with inline staged scenes banner
    const stagedBanner = await waitFor(() =>
      view.getByTestId("insar-workbench-staged-banner"),
    );
    assert.ok(stagedBanner.textContent?.includes("2"));

    // Receiving a new focusTabRequest from Map Workbench switches directly to classic_steps Step 01
    view.rerender(
      React.createElement(InsarProcessingPage, {
        scenes: sampleScenes,
        initialViewMode: "workbench",
        focusTabRequest: { tab: "compose", nonce: 1 },
        onOpenAccountSettings: () => {},
      }),
    );

    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-standard-workbench") === null);
      assert.ok(view.getByTestId("hyp3-staged-scenes-card") !== null);
    });

    // Manually toggling back to workbench preserves staged scene visibility with 1-click return
    fireEvent.click(view.getByTestId("insar-switch-to-workbench-btn"));
    const returnBtn = await waitFor(() =>
      view.getByTestId("insar-workbench-open-pairing-btn"),
    );
    fireEvent.click(returnBtn);
    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-standard-workbench") === null);
      assert.ok(view.getByTestId("hyp3-staged-scenes-card") !== null);
    });
  } finally {
    cleanup();
    setHyp3TestAdapter(null);
    setInsarProjectTestAdapterForTests(null);
  }
});

test("useHyp3BackgroundMonitor skips initial succeeded jobs, polls active jobs, emits transition once, and stops on 401", async () => {
  const transitions: Array<{ succeededCount: number; failedCount: number }> = [];
  let syncCalls = 0;
  let should401 = false;
  let shouldFailTransient = false;
  const timestamps: number[] = [];

  function Harness({
    jobs,
    paused = false,
  }: {
    jobs: Hyp3TrackedJob[];
    paused?: boolean;
  }) {
    const [stateJobs, setStateJobs] = React.useState(jobs);
    React.useEffect(() => {
      setStateJobs(jobs);
    }, [jobs]);
    const status = useHyp3BackgroundMonitor({
      jobs: stateJobs,
      initialized: true,
      deployment: "basic",
      readiness: "ready",
      paused,
      baseIntervalMs: 20,
      maxBackoffMs: 80,
      onJobsSynced: (next) => setStateJobs(next),
      onJobTransitions: (s) =>
        transitions.push({ succeededCount: s.succeededCount, failedCount: s.failedCount }),
      syncFn: async () => {
        syncCalls += 1;
        timestamps.push(Date.now());
        if (should401) {
          throw { code: "HYP3_UNAUTHORIZED", message: "HTTP 401 Unauthorized" };
        }
        if (shouldFailTransient) {
          shouldFailTransient = false;
          throw new Error("network timeout");
        }
        return {
          jobs: [makeJob("job-old", "SUCCEEDED"), makeJob("job-run", "SUCCEEDED")],
          truncated: false,
        };
      },
      refreshAccountFn: async () => {
        throw new Error("skip");
      },
    });
    return React.createElement(
      "div",
      null,
      React.createElement("span", { "data-testid": "active" }, String(status.activeCount)),
      React.createElement("span", { "data-testid": "ok" }, String(status.unreadSucceeded)),
      React.createElement("span", { "data-testid": "fail" }, String(status.unreadFailed)),
      React.createElement("span", { "data-testid": "paused401" }, String(status.authPaused)),
      React.createElement("button", {
        type: "button",
        "data-testid": "clear",
        onClick: status.clearUnread,
      }),
    );
  }

  try {
    // 1. Transient error backs off, then retry succeeds and emits exactly 1 completion (never job-old)
    shouldFailTransient = true;
    const view = render(
      React.createElement(Harness, {
        jobs: [makeJob("job-old", "SUCCEEDED"), makeJob("job-run", "RUNNING")],
      }),
    );

    await waitFor(
      () => {
        assert.equal(view.getByTestId("ok").textContent, "1");
        assert.equal(view.getByTestId("active").textContent, "0");
      },
      { timeout: 1000 },
    );
    assert.ok(syncCalls >= 2, `expected transient retry, got ${syncCalls}`);
    assert.deepEqual(transitions, [{ succeededCount: 1, failedCount: 0 }]);

    fireEvent.click(view.getByTestId("clear"));
    assert.equal(view.getByTestId("ok").textContent, "0");

    // 2. 401 pauses polling permanently until auth changes
    cleanup();
    syncCalls = 0;
    should401 = true;
    const view2 = render(
      React.createElement(Harness, {
        jobs: [makeJob("job-auth", "RUNNING")],
      }),
    );
    await waitFor(
      () => {
        assert.equal(view2.getByTestId("paused401").textContent, "true");
      },
      { timeout: 1000 },
    );
    const countAfter401 = syncCalls;
    await act(async () => {
      await new Promise((r) => setTimeout(r, 80));
    });
    assert.equal(syncCalls, countAfter401);
  } finally {
    cleanup();
  }
});

test("R1 P1-1: classic Step 02 Hyp3JobsPanel disables polling when switched to workbench or route inactive", async () => {
  setCurrentLocale("zh-CN");
  let getStateCalls = 0;
  const origSetInterval = window.setInterval;
  const active15sIntervals = new Set<number>();
  window.setInterval = ((handler: TimerHandler, timeout?: number, ...args: unknown[]) => {
    const id = origSetInterval(handler, timeout, ...(args as []));
    if (timeout === 15000) active15sIntervals.add(id as unknown as number);
    return id;
  }) as typeof window.setInterval;
  const origClearInterval = window.clearInterval;
  window.clearInterval = ((id?: number) => {
    if (typeof id === "number") active15sIntervals.delete(id);
    origClearInterval(id);
  }) as typeof window.clearInterval;

  setHyp3TestAdapter({
    getState: async () => {
      getStateCalls += 1;
      return {
        earthdata_readiness: "ready",
        prefs: { deployment: "basic", default_output_dir: null },
        jobs: [makeJob("job-active-1", "RUNNING")],
        active_downloads: [],
      };
    },
    syncJobs: async () => ({
      jobs: [makeJob("job-active-1", "RUNNING")],
      truncated: false,
    }),
  });
  setInsarProjectTestAdapterForTests({
    listProjects: async () => [],
    inspectProject: async (): Promise<InsarProjectInspection> => {
      throw new Error("no project");
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        active: true,
        initialViewMode: "classic_steps",
        focusTabRequest: { tab: "compose", composeView: "jobs", nonce: 1 },
        onOpenAccountSettings: () => {},
      }),
    );

    await waitFor(() => {
      assert.equal(active15sIntervals.size, 1);
      assert.ok(getStateCalls >= 1);
    });

    // Switch to workbench: classic Step 02 panel must immediately drop its 15s polling interval
    fireEvent.click(view.getByTestId("insar-switch-to-workbench-btn"));
    await waitFor(() => {
      assert.equal(active15sIntervals.size, 0);
    });

    // Switch back to classic_steps Step 02 -> interval returns; then set route inactive -> drops to 0
    fireEvent.click(view.getByTestId("insar-mode-classic-btn"));
    await waitFor(() => {
      assert.equal(active15sIntervals.size, 1);
    });

    view.rerender(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        active: false,
        initialViewMode: "classic_steps",
        focusTabRequest: { tab: "compose", composeView: "jobs", nonce: 1 },
        onOpenAccountSettings: () => {},
      }),
    );
    await waitFor(() => {
      assert.equal(active15sIntervals.size, 0);
    });
  } finally {
    window.setInterval = origSetInterval;
    window.clearInterval = origClearInterval;
    cleanup();
    setHyp3TestAdapter(null);
    setInsarProjectTestAdapterForTests(null);
  }
});

test("R1 P1-2: project-filtered sync keeps other running batches in parent state and monitor baselines", async () => {
  setCurrentLocale("zh-CN");
  const projAJob: Hyp3TrackedJob = {
    ...makeJob("job-a", "SUCCEEDED"),
    local_project_name: "proj-A",
    job: { ...makeJob("job-a", "SUCCEEDED").job, name: "proj-A" },
  };
  const projBRunning: Hyp3TrackedJob = {
    ...makeJob("job-b", "RUNNING"),
    local_project_name: "proj-B",
    job: { ...makeJob("job-b", "RUNNING").job, name: "proj-B" },
  };
  let reportedLatest: Hyp3TrackedJob[] = [];

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: [projAJob, projBRunning],
      active_downloads: [],
    }),
    syncJobs: async (_dep, nameFilter) => ({
      jobs: nameFilter === "proj-A" ? [projAJob] : [projAJob, projBRunning],
      truncated: false,
    }),
  });

  try {
    const view = render(
      React.createElement(Hyp3JobsPanel, {
        active: true,
        onJobsChange: (jobs) => {
          reportedLatest = jobs;
        },
      }),
    );

    await waitFor(() => {
      assert.equal(reportedLatest.length, 2);
    });

    fireEvent.change(view.getByTestId("hyp3-sync-project-input"), {
      target: { value: "proj-A" },
    });
    fireEvent.click(view.getByTestId("hyp3-sync-project-btn"));

    await waitFor(() => {
      assert.ok(reportedLatest.some((j) => j.job.job_id === "job-a"));
      assert.ok(reportedLatest.some((j) => j.job.job_id === "job-b"));
    });

    // Also verify useHyp3BackgroundMonitor keeps baselines across partial snapshots
    cleanup();
    const transitions: Array<{ succeededCount: number; failedCount: number }> = [];
    function PartialHarness({ jobs }: { jobs: Hyp3TrackedJob[] }) {
      const status = useHyp3BackgroundMonitor({
        jobs,
        initialized: true,
        deployment: "basic",
        readiness: "ready",
        paused: true,
        onJobsSynced: () => {},
        onJobTransitions: (s) =>
          transitions.push({ succeededCount: s.succeededCount, failedCount: s.failedCount }),
      });
      return React.createElement("span", { "data-testid": "ok" }, String(status.unreadSucceeded));
    }

    const partialView = render(
      React.createElement(PartialHarness, { jobs: [projAJob, projBRunning] }),
    );
    // Partial snapshot containing only proj-A must NOT erase proj-B's RUNNING baseline
    partialView.rerender(React.createElement(PartialHarness, { jobs: [projAJob] }));
    // Later full snapshot with proj-B SUCCEEDED must still emit transition once
    partialView.rerender(
      React.createElement(PartialHarness, {
        jobs: [projAJob, { ...projBRunning, job: { ...projBRunning.job, status_code: "SUCCEEDED" } }],
      }),
    );
    await waitFor(() => {
      assert.equal(partialView.getByTestId("ok").textContent, "1");
    });
    assert.deepEqual(transitions, [{ succeededCount: 1, failedCount: 0 }]);
  } finally {
    cleanup();
    setHyp3TestAdapter(null);
  }
});

test("R1 P1-3: viewingJobsPanel suppresses duplicate unread badge/toast while still advancing baseline", async () => {
  const transitions: Array<{ succeededCount: number; failedCount: number }> = [];
  function ViewHarness({
    jobs,
    viewingJobsPanel,
  }: {
    jobs: Hyp3TrackedJob[];
    viewingJobsPanel: boolean;
  }) {
    const status = useHyp3BackgroundMonitor({
      jobs,
      initialized: true,
      deployment: "basic",
      readiness: "ready",
      paused: true,
      viewingJobsPanel,
      onJobsSynced: () => {},
      onJobTransitions: (s) =>
        transitions.push({ succeededCount: s.succeededCount, failedCount: s.failedCount }),
    });
    return React.createElement("span", { "data-testid": "ok" }, String(status.unreadSucceeded));
  }

  try {
    const view = render(
      React.createElement(ViewHarness, {
        jobs: [makeJob("job-fg", "RUNNING")],
        viewingJobsPanel: true,
      }),
    );
    view.rerender(
      React.createElement(ViewHarness, {
        jobs: [makeJob("job-fg", "SUCCEEDED")],
        viewingJobsPanel: true,
      }),
    );
    await act(async () => {
      await new Promise((r) => setTimeout(r, 10));
    });
    assert.equal(view.getByTestId("ok").textContent, "0");
    assert.deepEqual(transitions, []);

    // Leaving the panel later must NOT replay the already-seen completion
    view.rerender(
      React.createElement(ViewHarness, {
        jobs: [makeJob("job-fg", "SUCCEEDED")],
        viewingJobsPanel: false,
      }),
    );
    await act(async () => {
      await new Promise((r) => setTimeout(r, 10));
    });
    assert.equal(view.getByTestId("ok").textContent, "0");
    assert.deepEqual(transitions, []);
  } finally {
    cleanup();
  }
});

test("R1 P2-1 & P2-2: initial focusTabRequest preserves batchName and InsarAssetExplorer sorts SOP-03 first with tier subtitles", async () => {
  setCurrentLocale("zh-CN");
  const makeStack = (id: string, name: string): IfgStackSummary => ({
    stack_id: id,
    name,
    source_kind: "hyp3",
    source_deployment: "basic",
    root_dir: `/tmp/${name}`,
    workspace_dir: `/tmp/${name}/mintpy`,
    product_count: 2,
    ready_product_count: 2,
    missing_path_count: 0,
    incomplete_layer_count: 0,
    corrupt_count: 0,
    total_bytes: 2048,
    has_conncomp_all: true,
    has_lv_phi_any: true,
    epoch_dates: ["20250101", "20250113"],
    duplicate_pair_warnings: [],
    job_types: ["INSAR_ISCE_BURST"],
    geometry_status: "ready",
    geometry_detail: null,
    crs_epsg: 32650,
    common_bounds: [0, 0, 1, 1],
    needs_clip_align: false,
    mintpy_ready: true,
    warnings: [],
    products: [],
    created_at: "2026-12-29T00:00:00Z",
    updated_at: "2026-12-29T00:00:00Z",
  });
  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [
        makeStack("stack-first", "batch-first"),
        makeStack("stack-alpha", "batch-alpha"),
      ],
      manifest_path: "/tmp/manifest.json",
      reconciled_hyp3_count: 0,
    }),
  });
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "missing",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: [],
      active_downloads: [],
    }),
  });

  try {
    // P2-1: initial mount with tab="inversion" and batchName="batch-alpha" retains batch selection (not defaulting to batch-first)
    const pageView = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        focusTabRequest: { tab: "inversion", batchName: "batch-alpha", nonce: 1 },
        onOpenAccountSettings: () => {},
      }),
    );
    await waitFor(() => {
      assert.ok(pageView.queryByTestId("insar-standard-workbench") === null);
      const alphaBtn = pageView.getByTestId("insar-inversion-batch-batch-alpha");
      const firstBtn = pageView.getByTestId("insar-inversion-batch-batch-first");
      assert.ok(alphaBtn.className.includes("bg-sp-selected"));
      assert.equal(firstBtn.className.includes("bg-sp-selected"), false);
    });
    cleanup();

    // P2-2: InsarAssetExplorer new-project SOP dropdown matches topbar sorting and tier descriptions
    const explorerView = render(
      React.createElement(InsarAssetExplorer, {
        open: true,
        onClose: () => {},
        manifest: null,
        assets: null,
        availableRecipes: sampleRecipes,
        availableStacks: [],
        selectedAssetId: null,
        onSelectAsset: () => {},
        compareMode: false,
        onToggleCompareMode: () => {},
        selectedCompareRunIds: [],
        onToggleCompareRunId: () => {},
        onOpenProjectDir: () => {},
        onCreateProject: async () => {},
        onAdoptProject: async () => {},
        createDialogOpen: true,
        onSetCreateDialogOpen: () => {},
        creatingProject: false,
        createProjectError: null,
      }),
    );
    fireEvent.click(explorerView.getByTestId("insar-project-initial-sop-select"));
    const options = explorerView.getAllByRole("option");
    assert.equal(options.length, 4);
    assert.ok(options[0].textContent?.includes("SOP-03"));
    assert.ok(options[0].textContent?.includes("推荐"));
    assert.ok(options[1].textContent?.includes("SOP-01"));
    assert.ok(options[1].textContent?.includes("实验性"));
    assert.ok(options[2].textContent?.includes("SOP-02"));
    assert.ok(options[2].textContent?.includes("实验性"));
    assert.ok(options[3].textContent?.includes("SOP-04"));
    assert.ok(options[3].textContent?.includes("进阶"));
  } finally {
    cleanup();
    setHyp3TestAdapter(null);
    setIfgManifestTestAdapterForTests(null);
  }
});
