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
import { InsarProcessingPage } from "./InsarProcessingPage";
import { InsarWorkbenchTopbar } from "./InsarWorkbenchTopbar";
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
    supported_l2_engines: [{ engine: "rust_local", label_key: "panels.insarSop.engineRustLocal", support_state: "executable" }],
    engine_support_state: "executable",
    nodes: [],
    default_params: {},
    locked_params: [],
  },
  {
    recipe_id: "sop_02_local_sbas",
    label_key: "panels.insarSop.sop02Label",
    description_key: "panels.insarSop.sop02Desc",
    default_l2_engine: "rust_local",
    supported_l2_engines: [{ engine: "rust_local", label_key: "panels.insarSop.engineRustLocal", support_state: "executable" }],
    engine_support_state: "executable",
    nodes: [],
    default_params: {},
    locked_params: [],
  },
  {
    recipe_id: "sop_03_hyp3_mintpy_sbas",
    label_key: "panels.insarSop.sop03Label",
    description_key: "panels.insarSop.sop03Desc",
    default_l2_engine: "hyp3_cloud",
    supported_l2_engines: [{ engine: "hyp3_cloud", label_key: "panels.insarSop.engineHyp3Cloud", support_state: "executable" }],
    engine_support_state: "executable",
    nodes: [],
    default_params: {},
    locked_params: [],
  },
  {
    recipe_id: "sop_04_external_stack_ingest",
    label_key: "panels.insarSop.sop04Label",
    description_key: "panels.insarSop.sop04Desc",
    default_l2_engine: "external_ingest",
    supported_l2_engines: [{ engine: "external_ingest", label_key: "panels.insarSop.engineExternalIngest", support_state: "executable" }],
    engine_support_state: "executable",
    nodes: [],
    default_params: {},
    locked_params: [],
  },
];

test("default workbench mode displays Beta badge and shared dismissible notice across mode switches", async () => {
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
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
      }),
    );

    const badge = await waitFor(() => view.getByTestId("insar-header-beta-badge"));
    assert.ok(badge.textContent?.includes("Beta"));
    const banner = view.getByTestId("insar-beta-banner");
    assert.ok(banner.textContent?.includes("v0.2.0 Beta"));

    // Dismissing banner persists across workbench <-> classic_steps switches
    fireEvent.click(view.getByTestId("insar-beta-banner-dismiss-btn"));
    assert.ok(view.queryByTestId("insar-beta-banner") === null);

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
  } finally {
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
