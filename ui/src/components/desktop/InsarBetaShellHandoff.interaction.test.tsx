import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { setCurrentLocale } from "@/i18n";
import type { SceneRow } from "@/lib/bridge";
import { setHyp3TestAdapter, type Hyp3AccountAndCosts, type Hyp3Deployment, type Hyp3TrackedJob } from "@/shell/api/hyp3";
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
  setInsarMintpyTestAdapterForTests,
  type InsarPipelineRunStatus,
} from "@/shell/api/insarMintpy";
import { emitLocalDesktopHostEvent } from "@/lib/desktopHostEvents";
import {
  InsarInversionTab,
  type InsarInversionRuntimeSummary,
  type InsarInversionWorkbenchController,
} from "./InsarInversionTab";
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
  {
    recipe_id: "sop_05_hyp3_dinsar",
    label_key: "panels.insarSop.sop05Label",
    description_key: "panels.insarSop.sop05Desc",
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
    assert.equal(options.length, 5);
    assert.ok(options[0].textContent?.includes("D-InSAR · 云端 HyP3 单景对差分"));
    assert.ok(options[0].textContent?.includes("推荐"));
    assert.ok(options[1].textContent?.includes("本地双景 DInSAR 差分"));
    assert.ok(options[1].textContent?.includes("实验性"));
    assert.ok(options[2].textContent?.includes("云端 HyP3 + 本地 MintPy 时序"));
    assert.ok(!options[2].textContent?.includes("SOP-03"));
    assert.ok(options[2].textContent?.includes("推荐"));
    assert.ok(options[2].textContent?.includes("Beta"));
    assert.ok(options[3].textContent?.includes("本地多景 SBAS 时序"));
    assert.ok(options[3].textContent?.includes("实验性"));
    assert.ok(options[4].textContent?.includes("外部干涉栈 / 时序导入"));
    assert.ok(options[4].textContent?.includes("进阶"));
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
    assert.equal(options.length, 5);
    assert.ok(options[0].textContent?.includes("D-InSAR · 云端 HyP3 单景对差分"));
    assert.ok(options[0].textContent?.includes("推荐"));
    assert.ok(options[1].textContent?.includes("本地双景 DInSAR 差分"));
    assert.ok(options[1].textContent?.includes("实验性"));
    assert.ok(options[2].textContent?.includes("云端 HyP3 + 本地 MintPy 时序"));
    assert.ok(!options[2].textContent?.includes("SOP-03"));
    assert.ok(options[2].textContent?.includes("推荐"));
    assert.ok(options[3].textContent?.includes("本地多景 SBAS 时序"));
    assert.ok(options[3].textContent?.includes("实验性"));
    assert.ok(options[4].textContent?.includes("外部干涉栈 / 时序导入"));
    assert.ok(options[4].textContent?.includes("进阶"));
  } finally {
    cleanup();
    setHyp3TestAdapter(null);
    setIfgManifestTestAdapterForTests(null);
  }
});

test("P1-12: useHyp3BackgroundMonitor refreshes account credits when last active job finishes (activeCount -> 0) and discards stale response on deployment switch", async () => {
  let resolveAccountA: ((acc: Hyp3AccountAndCosts) => void) | null = null;
  let resolveAccountB: ((acc: Hyp3AccountAndCosts) => void) | null = null;
  const syncedAccounts: Array<Hyp3AccountAndCosts | null> = [];
  let refreshCall = 0;

  const makeAccount = (remaining: number, deployment: Hyp3Deployment): Hyp3AccountAndCosts =>
    ({
      deployment,
      quota: {
        user_id: "u1",
        remaining_credits: remaining,
        max_jobs_per_month: 1000,
        unlimited: false,
      },
      costs: {},
    }) as unknown as Hyp3AccountAndCosts;

  function CreditMonitorHarness({
    initialJobs,
    deployment,
  }: {
    initialJobs: Hyp3TrackedJob[];
    deployment: Hyp3Deployment;
  }) {
    const [jobs, setJobs] = React.useState(initialJobs);
    const status = useHyp3BackgroundMonitor({
      jobs,
      initialized: true,
      deployment,
      readiness: "ready",
      baseIntervalMs: 15,
      maxBackoffMs: 60,
      onJobsSynced: (next) => setJobs(next),
      onAccountSynced: (acc) => syncedAccounts.push(acc),
      syncFn: async (dep) => ({
        jobs: [{ ...makeJob("job-last", "SUCCEEDED"), deployment: dep }],
        truncated: false,
      }),
      refreshAccountFn: async (dep) => {
        refreshCall += 1;
        if (refreshCall === 1) {
          return await new Promise<Hyp3AccountAndCosts>((resolve) => {
            resolveAccountA = resolve;
          });
        }
        return await new Promise<Hyp3AccountAndCosts>((resolve) => {
          resolveAccountB = resolve;
        });
      },
    });
    return React.createElement(
      "div",
      null,
      React.createElement("span", { "data-testid": "active-count" }, String(status.activeCount)),
    );
  }

  try {
    // 1. Last active job completes -> onJobsSynced drops activeCount 1 -> 0 (running polling effect cleanup)
    //    while refreshAccountFn is still in flight; resolving afterward MUST still deliver credits!
    const view = render(
      React.createElement(CreditMonitorHarness, {
        initialJobs: [makeJob("job-last", "RUNNING")],
        deployment: "basic",
      }),
    );
    await waitFor(
      () => {
        assert.equal(view.getByTestId("active-count").textContent, "0");
        assert.equal(refreshCall, 1);
      },
      { timeout: 1000 },
    );

    await act(async () => {
      resolveAccountA?.(makeAccount(842, "basic"));
      await Promise.resolve();
    });
    assert.equal(syncedAccounts.length, 1);
    assert.equal(
      (syncedAccounts[0] as unknown as { quota?: { remaining_credits?: number } })?.quota
        ?.remaining_credits,
      842,
    );

    // 2. Switching deployment while refreshAccountFn is in flight MUST discard stale deployment credits
    cleanup();
    const view2 = render(
      React.createElement(CreditMonitorHarness, {
        initialJobs: [makeJob("job-last", "RUNNING")],
        deployment: "basic",
      }),
    );
    await waitFor(
      () => {
        assert.equal(view2.getByTestId("active-count").textContent, "0");
        assert.equal(refreshCall, 2);
      },
      { timeout: 1000 },
    );
    view2.rerender(
      React.createElement(CreditMonitorHarness, {
        initialJobs: [makeJob("job-last", "RUNNING")],
        deployment: "plus",
      }),
    );
    await act(async () => {
      resolveAccountB?.(makeAccount(123, "basic"));
      await Promise.resolve();
    });
    assert.equal(
      syncedAccounts.length,
      1,
      "stale account refresh from previous deployment must be discarded",
    );
  } finally {
    cleanup();
  }
});

test("P1-12: InsarInversionTab discards Project A MintPy completion after switching workspace to Project B", async () => {
  let resolveRunA: ((status: InsarPipelineRunStatus) => void) | null = null;
  let applyCorrectionsCalls = 0;
  const settledEvents: Array<{ workspaceDir: string | null; finalState: string }> = [];
  const controllerRef: React.MutableRefObject<InsarInversionWorkbenchController | null> = {
    current: null,
  };

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [],
      manifest_path: "/tmp/manifest.json",
      reconciled_hyp3_count: 0,
    }),
  });
  setInsarMintpyTestAdapterForTests({
    probe: async () => ({
      ready: true,
      has_mintpy: true,
      has_gdal: true,
      has_pyaps: false,
      python_path: "/usr/bin/python3",
      conda_env_path: "/opt/env",
      versions: {},
      missing: [],
      message_zh: "ok",
    }),
    runPipeline: async () =>
      await new Promise<InsarPipelineRunStatus>((resolve) => {
        resolveRunA = resolve;
      }),
    applyCorrections: async () => {
      applyCorrectionsCalls += 1;
      return { status: "ok" } as never;
    },
    getRunStatus: async (wsDir: string) => ({
      run_id: wsDir.includes("projB") ? "run-proj-b" : "run-proj-a",
      workspace_dir: wsDir,
      mintpy_dir: `${wsDir}/mintpy`,
      state: wsDir.includes("projB") ? "completed" : "running",
      current_stage: null,
      stages: [],
      started_at: "2026-12-29T00:00:00Z",
      updated_at: "2026-12-29T00:01:00Z",
      ended_at: wsDir.includes("projB") ? "2026-12-29T00:01:00Z" : null,
      error: null,
      mode_quality: null,
    }),
    queryResult: async (req) => ({
      status: "ok",
      workspace_dir: req.workspace_dir,
      dates: ["20260101", "20260113"],
      shape: [2, 2],
      colormap: "roma",
      bounds_latlon: [30, 114, 31, 115],
      stats: {
        min_mm_yr: req.workspace_dir.includes("projB") ? -12.5 : -99.9,
        max_mm_yr: req.workspace_dir.includes("projB") ? 8.2 : 99.9,
        mean_mm_yr: 0,
        p98_abs_mm_yr: 10,
        valid_sampled_pixels: 4,
      },
    }),
  });

  try {
    render(
      React.createElement(InsarInversionTab, {
        active: true,
        pageActive: true,
        deployment: "basic",
        jobs: [],
        selectedBatchName: null,
        onSelectBatchName: () => {},
        activeSubStep: "04",
        controlledByParent: true,
        workbenchControllerRef: controllerRef,
        onPipelineSettled: (evt) =>
          settledEvents.push({ workspaceDir: evt.workspaceDir, finalState: evt.finalState }),
      }),
    );

    await waitFor(() => assert.ok(controllerRef.current !== null));

    // Start MintPy run on Project A
    const runPromise = controllerRef.current!.runPipeline(undefined, "/tmp/ws-projA", null, null);
    await waitFor(() => assert.ok(resolveRunA !== null));

    // User switches to Project B while Project A's runPipeline is still in flight
    await act(async () => {
      await controllerRef.current!.hydrateWorkspace("/tmp/ws-projB");
    });

    // Now Project A's runPipeline resolves late -> MUST be discarded (no applyCorrections, no settled pollution)
    await act(async () => {
      resolveRunA!({
        run_id: "run-proj-a",
        workspace_dir: "/tmp/ws-projA",
        mintpy_dir: "/tmp/ws-projA/mintpy",
        state: "completed",
        current_stage: null,
        stages: [],
        started_at: "2026-12-29T00:00:00Z",
        updated_at: "2026-12-29T00:02:00Z",
        ended_at: "2026-12-29T00:02:00Z",
        error: null,
        mode_quality: null,
      });
      await runPromise;
    });

    assert.equal(
      applyCorrectionsCalls,
      0,
      "stale Project A pipeline must not proceed to applyCorrections after switching to Project B",
    );
    assert.equal(
      settledEvents.length,
      0,
      "stale Project A pipeline must not emit settled results over Project B",
    );
  } finally {
    cleanup();
    setInsarMintpyTestAdapterForTests(null);
    setIfgManifestTestAdapterForTests(null);
  }
});

test("PR #277 review: first-run self-binding preserves active run, live events, and settlement while real project switch still invalidates", async () => {
  let resolveRunFirst: ((status: InsarPipelineRunStatus) => void) | null = null;
  let resolveRunOtherProj: ((status: InsarPipelineRunStatus) => void) | null = null;
  let runCallIdx = 0;
  let applyCorrectionsCalls = 0;
  let queryResultCalls = 0;
  const boundWorkspaces: Array<string | null> = [];
  const settledEvents: Array<{ workspaceDir: string | null; finalState: string }> = [];
  let latestRuntime: InsarInversionRuntimeSummary | null = null;
  const controllerRef: React.MutableRefObject<InsarInversionWorkbenchController | null> = {
    current: null,
  };

  const firstRunStack: IfgStackSummary = {
    stack_id: "stack-first-run",
    name: "First Run Stack",
    source_kind: "hyp3",
    root_dir: "/tmp/stack-first-run",
    workspace_dir: null,
    sensor: "Sentinel-1",
    product_count: 4,
    epoch_dates: ["20260101", "20260113", "20260125"],
    bperp_known_count: 4,
    verified_ok: true,
    mintpy_ready: true,
    warnings: [],
    products: [],
    created_at: "2026-12-29T00:00:00Z",
    updated_at: "2026-12-29T00:00:00Z",
  };

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [firstRunStack],
      manifest_path: "/tmp/manifest.json",
      reconciled_hyp3_count: 0,
    }),
    prepareWorkspace: async () => ({
      stack_id: "stack-first-run",
      effective_input_dir: "/tmp/ws-first-run/input",
      workspace_dir: "/tmp/ws-first-run",
      unpacked_pair_count: 4,
      total_pair_count: 4,
      valid_bperp_count: 4,
      generated_files: ["smallbaselineApp.cfg"],
      warnings: [],
    }),
  });
  setInsarMintpyTestAdapterForTests({
    probe: async () => ({
      ready: true,
      has_mintpy: true,
      has_gdal: true,
      has_pyaps: false,
      python_path: "/usr/bin/python3",
      conda_env_path: "/opt/env",
      versions: {},
      missing: [],
      message_zh: "ok",
    }),
    runPipeline: async () => {
      runCallIdx += 1;
      return await new Promise<InsarPipelineRunStatus>((resolve) => {
        if (runCallIdx === 1) {
          resolveRunFirst = resolve;
        } else {
          resolveRunOtherProj = resolve;
        }
      });
    },
    applyCorrections: async () => {
      applyCorrectionsCalls += 1;
      return { status: "ok" } as never;
    },
    getRunStatus: async (wsDir: string) => ({
      run_id: "run-hydrated",
      workspace_dir: wsDir,
      mintpy_dir: `${wsDir}/mintpy`,
      state: "completed",
      current_step: null,
      stages: [],
      updated_at: "2026-12-29T00:01:00Z",
      error: null,
      mode_quality: null,
    }),
    queryResult: async (req) => {
      queryResultCalls += 1;
      return {
        status: "ok",
        workspace_dir: req.workspace_dir,
        dates: ["20260101", "20260113"],
        shape: [0, 0],
        colormap: "roma",
        bounds_latlon: [30, 114, 31, 115],
        stats: {
          min_mm_yr: -15.0,
          max_mm_yr: 9.0,
          mean_mm_yr: -1.2,
          p98_abs_mm_yr: 12.0,
          valid_sampled_pixels: 4,
        },
      };
    },
  });

  try {
    render(
      React.createElement(InsarInversionTab, {
        active: true,
        pageActive: true,
        deployment: "basic",
        jobs: [],
        selectedBatchName: null,
        onSelectBatchName: () => {},
        activeSubStep: "04",
        controlledByParent: true,
        workbenchControllerRef: controllerRef,
        onRuntimeStatusChange: (summary) => {
          latestRuntime = summary;
        },
        onStackOrWorkspaceBound: ({ workspaceDir }) => {
          boundWorkspaces.push(workspaceDir ?? null);
          // Mirror InsarProcessingPage -> InsarStandardWorkbenchView.applyInspection -> hydrateWorkspace
          void controllerRef.current?.hydrateWorkspace(workspaceDir ?? null, "proj-first");
        },
        onPipelineSettled: (evt) =>
          settledEvents.push({ workspaceDir: evt.workspaceDir, finalState: evt.finalState }),
      }),
    );

    await waitFor(() => assert.ok(controllerRef.current !== null));

    // (a) First run with linked manifest and NO linked workspace yet (overrideWorkspaceDir = null)
    const firstRunPromise = controllerRef.current!.runPipeline(
      undefined,
      null,
      "stack-first-run",
      {
        projectId: "proj-first",
        recipeId: "sop_03_hyp3_mintpy_sbas",
        l2Engine: "hyp3_cloud",
      },
    );

    await waitFor(() => {
      assert.ok(resolveRunFirst !== null);
      assert.deepEqual(boundWorkspaces, ["/tmp/ws-first-run"]);
    });

    // Simulate async post-recipe-update inspection refresh invoking hydrateWorkspace again mid-run
    await act(async () => {
      await controllerRef.current!.hydrateWorkspace("/tmp/ws-first-run/", "proj-first");
    });

    // Running indicator MUST remain active and live pipeline event subscription MUST stay alive
    await waitFor(() => {
      assert.equal(
        latestRuntime?.pipelineState,
        "running",
        "self-binding hydrateWorkspace must preserve running state",
      );
    });
    await act(async () => {
      emitLocalDesktopHostEvent("insar:pipeline-event", {
        type: "run_started",
        run_id: "run-first-1",
        workspace_dir: "/tmp/ws-first-run",
        timestamp: "2026-12-29T00:00:25Z",
      });
      emitLocalDesktopHostEvent("insar:pipeline-event", {
        type: "step_started",
        run_id: "run-first-1",
        workspace_dir: "/tmp/ws-first-run",
        step: "invert_network",
        timestamp: "2026-12-29T00:00:30Z",
      });
    });
    await waitFor(() => {
      assert.equal(
        latestRuntime?.currentStep,
        "invert_network",
        "self-binding hydrateWorkspace must keep live pipeline event subscription alive",
      );
    });

    // Complete first run -> corrections, overview query, and onPipelineSettled MUST all execute
    await act(async () => {
      resolveRunFirst!({
        run_id: "run-first-1",
        workspace_dir: "/tmp/ws-first-run",
        mintpy_dir: "/tmp/ws-first-run/mintpy",
        state: "completed",
        current_step: null,
        stages: [],
        updated_at: "2026-12-29T00:02:00Z",
        error: null,
        mode_quality: null,
      });
      await firstRunPromise;
    });

    assert.equal(applyCorrectionsCalls, 1, "first run must not skip applyCorrections after self-binding");
    assert.equal(queryResultCalls, 1, "first run must not skip queryResult overview after self-binding");
    assert.deepEqual(settledEvents, [
      { workspaceDir: "/tmp/ws-first-run", finalState: "completed" },
    ]);

    // (b) Switching to a DIFFERENT projectId (even with the same workspaceDir) MUST invalidate the in-flight run
    const secondRunPromise = controllerRef.current!.runPipeline(
      undefined,
      "/tmp/ws-first-run",
      null,
      {
        projectId: "proj-first",
        recipeId: "sop_03_hyp3_mintpy_sbas",
        l2Engine: "hyp3_cloud",
      },
    );
    await waitFor(() => assert.ok(resolveRunOtherProj !== null));

    await act(async () => {
      await controllerRef.current!.hydrateWorkspace("/tmp/ws-first-run", "proj-different");
    });
    await waitFor(() => {
      assert.notEqual(
        latestRuntime?.pipelineState,
        "running",
        "switching to a different project must clear running indicator",
      );
    });

    // Live events from old run must be unsubscribed and ignored
    await act(async () => {
      emitLocalDesktopHostEvent("insar:pipeline-event", {
        type: "run_started",
        run_id: "run-stale-2",
        workspace_dir: "/tmp/ws-first-run",
        timestamp: "2026-12-29T00:02:55Z",
      });
      emitLocalDesktopHostEvent("insar:pipeline-event", {
        type: "step_started",
        run_id: "run-stale-2",
        workspace_dir: "/tmp/ws-first-run",
        step: "velocity",
        timestamp: "2026-12-29T00:03:00Z",
      });
    });
    assert.notEqual(
      latestRuntime?.currentStep,
      "velocity",
      "switching projects must unsubscribe old pipeline event listener",
    );

    await act(async () => {
      resolveRunOtherProj!({
        run_id: "run-stale-2",
        workspace_dir: "/tmp/ws-first-run",
        mintpy_dir: "/tmp/ws-first-run/mintpy",
        state: "completed",
        current_step: null,
        stages: [],
        updated_at: "2026-12-29T00:03:30Z",
        error: null,
        mode_quality: null,
      });
      await secondRunPromise;
    });

    assert.equal(applyCorrectionsCalls, 1, "stale run after project switch must not invoke applyCorrections");
    assert.equal(settledEvents.length, 1, "stale run after project switch must not emit onPipelineSettled");
  } finally {
    cleanup();
    setInsarMintpyTestAdapterForTests(null);
    setIfgManifestTestAdapterForTests(null);
  }
});
