import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import type { ExternalGisInspectReport, SceneRow } from "@/lib/bridge";
import {
  setHyp3TestAdapter,
  type Hyp3AccountAndCosts,
  type Hyp3NewJobRequest,
  type Hyp3StateSnapshot,
  type Hyp3TrackedJob,
} from "@/shell/api/hyp3";
import {
  setInsarMintpyTestAdapterForTests,
  type InsarPipelineRunRequest,
} from "@/shell/api/insarMintpy";
import { emitLocalDesktopHostEvent } from "@/lib/desktopHostEvents";
import {
  setIfgManifestTestAdapterForTests,
  type IfgPrepareWorkspaceRequest,
  type IfgStackSummary,
} from "@/shell/api/ifgManifest";
import { InsarProcessingPage } from "./InsarProcessingPage";
import { InsarBaselineNetworkChart } from "./InsarBaselineNetworkChart";
import { buildInsarBaselineNetwork } from "@/lib/insarBaselinePlot";
import type { AgentInsarLiveContextSnapshot } from "@/lib/insarLiveContext";
import { extractHyp3CandidateFromScene } from "@/shell/api/hyp3";
import { Hyp3JobsPanel } from "./Hyp3JobsPanel";

function makeScene(overrides: Partial<SceneRow>): SceneRow {
  return {
    scene_id: "ASF::SENTINEL-1::placeholder",
    platform: "SENTINEL-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV",
    acquisition_datetime: "2025-01-01T10:00:00Z",
    absolute_orbit: 50000,
    relative_orbit: 42,
    path: 42,
    frame: 120,
    orbit_direction: "ASCENDING",
    has_url: true,
    ...overrides,
  };
}

const burstScenes: SceneRow[] = [
  makeScene({
    product_key: "ASF::SLC-BURST::S1_136231_IW2_20250101T022312_VV_7C85-BURST",
    scene_id: "ASF::SLC-BURST::S1_136231_IW2_20250101T022312_VV_7C85-BURST",
    processing_level: "BURST",
    acquisition_datetime: "2025-01-01T02:23:12Z",
  }),
  makeScene({
    product_key: "ASF::SLC-BURST::S1_136231_IW2_20250113T022312_VV_9912-BURST",
    scene_id: "ASF::SLC-BURST::S1_136231_IW2_20250113T022312_VV_9912-BURST",
    processing_level: "BURST",
    acquisition_datetime: "2025-01-13T02:23:12Z",
  }),
  makeScene({
    product_key: "ASF::SLC-BURST::S1_136231_IW2_20251015T022312_VV_AA10-BURST",
    scene_id: "ASF::SLC-BURST::S1_136231_IW2_20251015T022312_VV_AA10-BURST",
    processing_level: "BURST",
    acquisition_datetime: "2025-10-15T02:23:12Z",
  }),
  makeScene({
    product_key: "ASF::SLC-BURST::S1_999888_IW1_20250201T022312_VV_BB22-BURST",
    scene_id: "ASF::SLC-BURST::S1_999888_IW1_20250201T022312_VV_BB22-BURST",
    processing_level: "BURST",
    acquisition_datetime: "2025-02-01T02:23:12Z",
  }),
];

test("InsarProcessingPage prompts for Earthdata credentials when missing and navigates to account settings", async () => {
  let openedSettings = false;
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "missing",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: [],
      active_downloads: [],
    }),
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: burstScenes,
        onOpenAccountSettings: () => {
          openedSettings = true;
        },
      })
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-earthdata-missing-banner"));
    });
    fireEvent.click(view.getByTestId("hyp3-open-account-settings-btn"));
    assert.equal(openedSettings, true);
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InsarProcessingPage empty-state provides direct workbench CTAs, syncs checked scenes, and switches cleanly to internal Cloud Jobs view", async () => {
  let wentToSource: string | undefined;
  let synced = false;
  let syncCalls = 0;

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "missing",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: [],
      active_downloads: [],
    }),
    syncJobs: async () => {
      syncCalls += 1;
      return { jobs: [], truncated: false, synced_at: "2026-11-22T01:00:00Z" };
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        workbenchCheckedCount: 2,
        onGoToWorkbench: (src) => {
          wentToSource = src ?? "default";
        },
        onSyncWorkbenchChecked: () => {
          synced = true;
        },
        onOpenAccountSettings: () => {},
      })
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-staged-empty-state") !== null);
    });

    fireEvent.click(view.getByTestId("hyp3-go-workbench-burst-btn"));
    assert.equal(wentToSource, "burst");

    fireEvent.click(view.getByTestId("hyp3-go-workbench-slc-btn"));
    assert.equal(wentToSource, "slc");

    fireEvent.click(view.getByTestId("hyp3-sync-workbench-btn"));
    assert.equal(synced, true);

    fireEvent.click(view.getByTestId("hyp3-switch-to-jobs-btn"));
    await waitFor(() => {
      assert.equal(view.getByTestId("insar-compose-subview-jobs").getAttribute("data-active"), "true");
      assert.ok(view.queryByTestId("hyp3-jobs-panel") !== null || view.queryByTestId("hyp3-sync-project-input") !== null);
    });
    assert.equal(syncCalls, 0);
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InsarProcessingPage uses live costs, filters temporal baseline, shows group summary, and blocks insufficient credits", async () => {
  const customAccount: Hyp3AccountAndCosts = {
    user: {
      user_id: "sar-user",
      credits_per_month: 8000,
      remaining_credits: 1,
      job_names: ["hefei-burst"],
    },
    costs: {
      rtc_gamma_by_resolution: { "30": 5, "20": 15, "10": 60 },
      insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
      insar_isce_burst_cost: 2,
      insar_isce_multi_burst_by_looks: {},
    },
    costs_from_server: true,
  };

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => customAccount,
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: burstScenes,
        onOpenAccountSettings: () => {},
      })
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-credits-badge").textContent?.includes("1"));
      assert.ok(view.getByTestId("hyp3-group-summary"));
      // 200d threshold excludes the 2025-01-13 -> 2025-10-15 (>200d) pair automatically
      assert.ok(view.getByTestId("hyp3-temporal-filtered-hint"));
      // 1 pair * 2 cr (from live custom cost table) > 1 cr remaining => blocked
      assert.ok(view.getByTestId("hyp3-insufficient-credits-alert"));
      assert.equal(
        (view.getByTestId("hyp3-submit-jobs-btn") as HTMLButtonElement).disabled,
        true
      );
    });

    // Clear temporal limit (0 = unlimited) -> both sequential pairs included => 2 * 2 = 4 credits
    fireEvent.change(view.getByTestId("hyp3-max-temporal-days"), { target: { value: "0" } });
    await waitFor(() => {
      assert.ok(view.queryByTestId("hyp3-temporal-filtered-hint") === null);
      assert.ok(view.getByTestId("hyp3-cost-estimate-bar").textContent?.includes("4"));
    });
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InsarProcessingPage keeps the latest deployment account request when responses arrive out of order", async () => {
  const pendingAccounts = new Map<
    string,
    { resolve: (account: Hyp3AccountAndCosts) => void }
  >();
  const requestedDeployments: string[] = [];
  const makeAccount = (remainingCredits: number): Hyp3AccountAndCosts => ({
    user: { user_id: "sar-user", credits_per_month: 8000, remaining_credits: remainingCredits },
    costs: {
      rtc_gamma_by_resolution: { "30": 5, "20": 15, "10": 60 },
      insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
      insar_isce_burst_cost: 2,
      insar_isce_multi_burst_by_looks: {},
    },
    costs_from_server: true,
  });

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [],
      active_downloads: [],
    }),
    savePrefs: async (prefs) => prefs,
    refreshAccountAndCosts: (deployment) => {
      requestedDeployments.push(deployment);
      return new Promise<Hyp3AccountAndCosts>((resolve) => {
        pendingAccounts.set(deployment, { resolve });
      });
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        onOpenAccountSettings: () => {},
      }),
    );
    await waitFor(() => assert.deepEqual(requestedDeployments, ["basic"]));

    fireEvent.click(view.getByTestId("hyp3-deployment-select"));
    fireEvent.click(view.getAllByRole("option")[1]);
    await waitFor(() => assert.deepEqual(requestedDeployments, ["basic", "plus"]));

    // Re-selecting the current deployment must coalesce with its in-flight load.
    fireEvent.click(view.getByTestId("hyp3-deployment-select"));
    fireEvent.click(view.getAllByRole("option")[1]);
    assert.deepEqual(requestedDeployments, ["basic", "plus"]);

    await act(async () => {
      pendingAccounts.get("basic")?.resolve(makeAccount(101));
    });
    assert.equal(view.getByTestId("hyp3-credits-badge").textContent?.includes("101"), false);
    assert.equal(view.getByTestId("hyp3-credits-badge").textContent?.includes("202"), false);
    assert.equal((view.getByTestId("hyp3-refresh-credits-btn") as HTMLButtonElement).disabled, true);

    await act(async () => {
      pendingAccounts.get("plus")?.resolve(makeAccount(202));
    });
    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-credits-badge").textContent?.includes("202"));
      assert.equal((view.getByTestId("hyp3-refresh-credits-btn") as HTMLButtonElement).disabled, false);
    });
    assert.deepEqual(requestedDeployments, ["basic", "plus"]);
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InsarProcessingPage runs validate_only and submit flows switching to jobs tab and calling onSubmitted", async () => {
  let validateCalled = 0;
  let submittedPayloads: Hyp3NewJobRequest[] = [];
  let submittedCallbackFired = false;

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => ({
      user: { user_id: "sar-user", credits_per_month: 8000, remaining_credits: 5000 },
      costs: {
        rtc_gamma_by_resolution: { "30": 5, "20": 15, "10": 60 },
        insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
        insar_isce_burst_cost: 1,
        insar_isce_multi_burst_by_looks: {},
      },
      costs_from_server: true,
    }),
    validateJobs: async (_dep, jobs) => {
      validateCalled += 1;
      return {
        validation: {
          normalized_jobs: jobs,
          per_job_costs: jobs.map(() => 1),
          total_credits: jobs.length,
        },
        server_validated_count: jobs.length,
      };
    },
    submitJobs: async (_dep, jobs) => {
      submittedPayloads = jobs;
      return {
        submitted_jobs: [],
        total_credits_estimated: jobs.length,
        partial_error: null,
        failed_from_index: null,
      };
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: burstScenes.slice(0, 2),
        onOpenAccountSettings: () => {},
        onSubmitted: () => {
          submittedCallbackFired = true;
        },
      })
    );

    await waitFor(() => {
      assert.equal(
        (view.getByTestId("hyp3-validate-only-btn") as HTMLButtonElement).disabled,
        false
      );
    });

    fireEvent.click(view.getByTestId("hyp3-validate-only-btn"));
    await waitFor(() => {
      assert.equal(validateCalled, 1);
      assert.ok(view.getByTestId("hyp3-validate-success-banner"));
    });

    fireEvent.click(view.getByTestId("hyp3-submit-jobs-btn"));
    await waitFor(() => {
      assert.equal(submittedPayloads.length, 1);
      assert.equal(submittedPayloads[0].job_type, "INSAR_ISCE_BURST");
      assert.equal(submittedCallbackFired, true);
      assert.equal(view.getByTestId("insar-compose-subview-jobs").getAttribute("data-active"), "true");
    });
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InsarProcessingPage surfaces partial chunk submit warning instead of switching tab silently", async () => {
  let submittedCallbackFired = false;
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => ({
      user: { user_id: "sar-user", credits_per_month: 8000, remaining_credits: 5000 },
      costs: {
        rtc_gamma_by_resolution: { "30": 5, "20": 15, "10": 60 },
        insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
        insar_isce_burst_cost: 1,
        insar_isce_multi_burst_by_looks: {},
      },
      costs_from_server: true,
    }),
    submitJobs: async () => ({
      submitted_jobs: [
        {
          deployment: "basic",
          last_synced_at: "2026-11-22T00:00:00Z",
          local_downloads: {},
          job: {
            job_id: "j-ok-1",
            job_type: "INSAR_ISCE_BURST",
            status_code: "PENDING",
            job_parameters: {},
            files: [],
          },
        },
      ],
      total_credits_estimated: 2,
      partial_error: "Insufficient credits on chunk 2",
      failed_from_index: 1,
    }),
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: burstScenes.slice(0, 2),
        onOpenAccountSettings: () => {},
        onSubmitted: () => {
          submittedCallbackFired = true;
        },
      })
    );

    await waitFor(() => {
      assert.equal(
        (view.getByTestId("hyp3-submit-jobs-btn") as HTMLButtonElement).disabled,
        false
      );
    });

    fireEvent.click(view.getByTestId("hyp3-submit-jobs-btn"));
    await waitFor(() => {
      const errBanner = view.getByTestId("hyp3-submit-error-banner");
      assert.ok(errBanner.textContent?.includes("1"));
      assert.ok(errBanner.textContent?.includes("Insufficient credits on chunk 2"));
    });
    assert.equal(submittedCallbackFired, false);
    assert.equal(
      view.getByTestId("insar-compose-subview-plan").getAttribute("aria-current"),
      "step"
    );
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("Hyp3JobsPanel loads locally without auto network sync, supports project sync, manifest badges, expired/deleted states, and batch download", async () => {
  let syncCalls: Array<string | null> = [];
  const startedDownloads: Array<{ jobId: string; filename: string }> = [];

  const initialJobs: Hyp3TrackedJob[] = [
    {
      deployment: "basic",
      last_synced_at: "2026-11-22T00:00:00Z",
      job: {
        job_id: "job-verified",
        job_type: "INSAR_ISCE_BURST",
        name: "hefei-proj",
        status_code: "SUCCEEDED",
        request_time: "2026-11-22T00:00:00Z",
        expiration_time: "2099-01-01T00:00:00Z",
        credit_cost: 1,
        job_parameters: {},
        files: [{ filename: "verified.zip", size: 1024, url: "https://hyp3-demo.s3.us-west-2.amazonaws.com/v.zip" }],
      },
      local_downloads: {
        "verified.zip": {
          saved_path: "/tmp/hyp3/verified.zip",
          bytes_written: 1024,
          downloaded_at: "2026-11-22T00:01:00Z",
          exists_on_disk: true,
          product_manifest: {
            job_type: "INSAR_ISCE_BURST",
            total_entries: 6,
            layers: [],
            missing_required: [],
            degraded_optional: [],
            mintpy_ready: true,
            mintpy_has_conncomp: true,
            valid: true,
          },
        },
      },
    },
    {
      deployment: "basic",
      last_synced_at: "2026-11-22T00:00:00Z",
      job: {
        job_id: "job-deleted",
        job_type: "INSAR_ISCE_BURST",
        name: "hefei-proj",
        status_code: "SUCCEEDED",
        request_time: "2026-11-22T00:00:00Z",
        expiration_time: "2099-01-01T00:00:00Z",
        credit_cost: 1,
        job_parameters: {},
        files: [{ filename: "missing-on-disk.zip", size: 2048, url: "https://hyp3-demo.s3.us-west-2.amazonaws.com/d.zip" }],
      },
      local_downloads: {
        "missing-on-disk.zip": {
          saved_path: "/tmp/hyp3/missing-on-disk.zip",
          bytes_written: 2048,
          downloaded_at: "2026-11-22T00:01:00Z",
          exists_on_disk: false,
          product_manifest: null,
        },
      },
    },
    {
      deployment: "basic",
      last_synced_at: "2026-11-22T00:00:00Z",
      job: {
        job_id: "job-expired",
        job_type: "RTC_GAMMA",
        name: "old-proj",
        status_code: "SUCCEEDED",
        request_time: "2026-10-01T00:00:00Z",
        expiration_time: "2026-10-15T00:00:00Z",
        credit_cost: 5,
        job_parameters: {},
        files: [{ filename: "old.zip", size: 4096, url: "https://hyp3-demo.s3.us-west-2.amazonaws.com/e.zip" }],
      },
      local_downloads: {},
    },
    {
      deployment: "basic",
      last_synced_at: "2026-11-22T00:00:00Z",
      job: {
        job_id: "job-failed",
        job_type: "INSAR_GAMMA",
        name: "bad-proj",
        status_code: "FAILED",
        request_time: "2026-11-22T00:00:00Z",
        job_parameters: {},
        files: [],
      },
      local_downloads: {},
    },
  ];

  const state: Hyp3StateSnapshot = {
    earthdata_readiness: "ready",
    prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
    jobs: initialJobs,
    active_downloads: [],
  };

  setHyp3TestAdapter({
    getState: async () => state,
    syncJobs: async (_dep, nameFilter) => {
      syncCalls.push(nameFilter ?? null);
      return { jobs: state.jobs, truncated: true, synced_at: "2026-11-22T01:00:00Z" };
    },
    refreshAccountAndCosts: async () => ({
      user: { user_id: "sar-user", remaining_credits: 7900, job_names: ["hefei-proj"] },
      costs: {
        rtc_gamma_by_resolution: { "30": 5 },
        insar_gamma_by_looks: { "20x4": 10 },
        insar_isce_burst_cost: 1,
        insar_isce_multi_burst_by_looks: {},
      },
      costs_from_server: true,
    }),
    downloadFile: async (deployment, jobId, filename) => {
      startedDownloads.push({ jobId, filename });
      return {
        progress: {
          deployment,
          job_id: jobId,
          filename,
          status: "downloading",
          bytes_downloaded: 0,
          total_bytes: 2048,
          speed_bps: 0,
          local_path: null,
          error: null,
        },
        already_downloaded: false,
      };
    },
  });

  try {
    const view = render(
      React.createElement(Hyp3JobsPanel, {
        active: true,
      })
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-manifest-badge-job-verified"));
      assert.ok(view.getByTestId("hyp3-expired-badge-job-expired"));
      assert.ok(view.getByTestId("hyp3-failed-job-notice-job-failed"));
      assert.equal(
        (view.getByTestId("hyp3-download-file-job-expired") as HTMLButtonElement).disabled,
        true
      );
      assert.ok(view.getByTestId("hyp3-download-file-job-deleted"));
      assert.ok(view.getByTestId("hyp3-open-dir-job-verified"));
    });

    // PRIV-REG-001: terminal local cache load must not auto-call remote sync
    assert.equal(syncCalls.length, 0);

    // Project-filtered manual sync + truncated warning banner
    fireEvent.change(view.getByTestId("hyp3-sync-project-input"), { target: { value: "hefei-proj" } });
    fireEvent.click(view.getByTestId("hyp3-sync-project-btn"));
    await waitFor(() => {
      assert.deepEqual(syncCalls, ["hefei-proj"]);
      assert.ok(view.getByTestId("hyp3-sync-truncated-banner"));
    });

    // Batch download triggers only the non-expired, non-downloaded file (job-deleted)
    fireEvent.click(view.getByTestId("hyp3-download-all-btn"));
    await waitFor(() => {
      assert.deepEqual(startedDownloads, [
        { jobId: "job-deleted", filename: "missing-on-disk.zip" },
      ]);
    });
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InsarProcessingPage vertical rail: live baseline network updates, inversion probe & send-to-inversion handoff", async () => {
  const readyJob: Hyp3TrackedJob = {
    deployment: "basic",
    last_synced_at: "2026-11-23T00:00:00Z",
    job: {
      job_id: "job-mintpy-1",
      job_type: "INSAR_ISCE_BURST",
      name: "hefei-ready-batch",
      status_code: "SUCCEEDED",
      request_time: "2026-11-23T00:00:00Z",
      expiration_time: "2099-01-01T00:00:00Z",
      credit_cost: 1,
      job_parameters: {},
      files: [{ filename: "ready.zip", size: 1024 * 1024, url: "https://d3gm2hf49xd6jj.cloudfront.net/a.zip" }],
    },
    local_downloads: {
      "ready.zip": {
        saved_path: "/tmp/hyp3/ready.zip",
        bytes_written: 1024 * 1024,
        downloaded_at: "2026-11-23T00:10:00Z",
        exists_on_disk: true,
        product_manifest: {
          job_type: "INSAR_ISCE_BURST",
          total_entries: 14,
          layers: [],
          missing_required: [],
          degraded_optional: [],
          mintpy_ready: true,
          mintpy_has_conncomp: true,
          valid: true,
        },
      },
    },
  };

  let runtimeSettingsOpened = false;
  const fakeInspectReport: ExternalGisInspectReport = {
    ok: true,
    platform: "darwin",
    prefs: { custom_paths: {} },
    toolchains: [],
    conda_environments: [
      {
        id: "insar",
        name: "insar",
        source: "conda",
        env_prefix: "/opt/conda/envs/insar",
        python_path: "/opt/conda/envs/insar/bin/python",
        python_version: "3.11.8",
        geo_packages: ["mintpy", "gdal", "rasterio"],
        verified: true,
        detail: "ready",
      },
    ],
  };

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [readyJob],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => ({
      user: { user_id: "sar-user", credits_per_month: 8000, remaining_credits: 7999 },
      costs: {
        rtc_gamma_by_resolution: { "30": 5 },
        insar_gamma_by_looks: { "20x4": 10 },
        insar_isce_burst_cost: 1,
        insar_isce_multi_burst_by_looks: {},
      },
      costs_from_server: true,
    }),
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: burstScenes.slice(0, 3),
        onOpenAccountSettings: () => {},
        onOpenRuntimeSettings: () => {
          runtimeSettingsOpened = true;
        },
        inspectExternalGisOverride: async () => fakeInspectReport,
      })
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-baseline-network-panel") !== null);
      assert.ok(view.getByTestId("insar-baseline-network-svg") !== null);
      // 200d threshold breaks link to 2025-10-15 -> disconnected (2 components)
      assert.ok(view.getByTestId("insar-baseline-connectivity-badge").textContent?.includes("2"));
    });

    // Set unlimited temporal baseline -> network becomes connected (1 component)
    fireEvent.change(view.getByTestId("hyp3-max-temporal-days"), { target: { value: "0" } });
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-baseline-connectivity-badge").textContent?.includes("1"));
    });

    // Click edge in baseline chart to exclude 1 pair (pairs drop from 2 to 1 -> disconnected again)
    const firstPairEdge = view.getByTestId(
      `baseline-edge-${burstScenes[0].product_key!.replace("ASF::SLC-BURST::", "")}::${burstScenes[1].product_key!.replace("ASF::SLC-BURST::", "")}`
    );
    fireEvent.click(firstPairEdge);
    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-cost-estimate-bar").textContent?.includes("1"));
      assert.ok(view.getByTestId("insar-baseline-connectivity-badge").textContent?.includes("2"));
    });

    // Switch to internal Cloud Jobs subview inside InSAR ① and hand off MintPy-ready job to Tab 2 (Inversion)
    fireEvent.click(view.getByTestId("insar-compose-subview-jobs"));
    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-send-to-inversion-job-mintpy-1") !== null);
    });

    fireEvent.click(view.getByTestId("hyp3-send-to-inversion-job-mintpy-1"));
    await waitFor(() => {
      assert.equal(view.getByTestId("insar-module-03-btn").getAttribute("data-active"), "true");
      assert.ok(view.getByTestId("insar-module-03-view") !== null);
      assert.ok(view.getByTestId("insar-inversion-batch-hefei-ready-batch") !== null);
      // Phase 1: standard HyP3 stack auditing must not be cluttered by the local SAFE preflight card.
      assert.equal(view.queryByTestId("insar-local-safe-preflight"), null);
      assert.ok((view.getByTestId("insar-export-mintpy-cfg-btn") as HTMLButtonElement).disabled === false);
      assert.ok((view.getByTestId("insar-export-mintpy-prep-btn") as HTMLButtonElement).disabled === false);
    });

    fireEvent.click(view.getByTestId("insar-step03-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-04-view") !== null);
      // Phase 1: the duplicated runtime status strip is gone; the workflow rail is the single env status.
      assert.equal(view.queryByTestId("insar-runtime-status-strip"), null);
      assert.ok(view.queryByTestId("insar-bind-conda-btn") === null);
      assert.ok(view.queryByTestId("insar-install-mintpy-trigger") === null);
    });

    fireEvent.click(view.getByTestId("insar-open-runtime-settings-btn"));
    assert.equal(runtimeSettingsOpened, true);
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InsarBaselineNetworkChart invokes SVG and Python export callbacks cleanly", () => {
  const candidates = burstScenes.slice(0, 2).map((s) => extractHyp3CandidateFromScene(s)!);
  const net = buildInsarBaselineNetwork({
    candidates,
    includedPairs: [
      { id: "p1", refId: candidates[0].granuleId, secId: candidates[1].granuleId, temporalDays: 12 },
    ],
  });
  let exportedSvg = "";
  let exportedPy = "";
  try {
    const view = render(
      React.createElement(InsarBaselineNetworkChart, {
        network: net,
        jobName: "hefei-export-test",
        jobType: "INSAR_ISCE_BURST",
        onExportSvg: (svg) => {
          exportedSvg = svg;
        },
        onExportPythonScript: (py) => {
          exportedPy = py;
        },
      })
    );
    fireEvent.click(view.getByTestId("insar-export-baseline-svg-btn"));
    fireEvent.click(view.getByTestId("insar-export-baseline-py-btn"));
    assert.ok(exportedSvg.includes("<svg"));
    assert.ok(exportedPy.includes("matplotlib"));
  } finally {
    cleanup();
  }
});

test("InsarProcessingPage separates orbital track stacks, resolves Bperp, switches to SBAS mode, and re-centers master on node click", async () => {
  const multiTrackScenes: SceneRow[] = [
    // Path 40 (3 dates)
    makeScene({
      product_key: "ASF::SLC-BURST::S1_084467_IW2_20260901T100450_VV_AA01-BURST",
      scene_id: "ASF::SLC-BURST::S1_084467_IW2_20260901T100450_VV_AA01-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2026-09-01T10:04:50Z",
      relative_orbit: 40,
      path: 40,
    }),
    makeScene({
      product_key: "ASF::SLC-BURST::S1_084467_IW2_20260913T100450_VV_AA02-BURST",
      scene_id: "ASF::SLC-BURST::S1_084467_IW2_20260913T100450_VV_AA02-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2026-09-13T10:04:50Z",
      relative_orbit: 40,
      path: 40,
    }),
    makeScene({
      product_key: "ASF::SLC-BURST::S1_084467_IW2_20260925T100450_VV_AA03-BURST",
      scene_id: "ASF::SLC-BURST::S1_084467_IW2_20260925T100450_VV_AA03-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2026-09-25T10:04:50Z",
      relative_orbit: 40,
      path: 40,
    }),
    // Path 142 (2 dates)
    makeScene({
      product_key: "ASF::SLC-BURST::S1_303048_IW2_20260908T100500_VV_BB01-BURST",
      scene_id: "ASF::SLC-BURST::S1_303048_IW2_20260908T100500_VV_BB01-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2026-09-08T10:05:00Z",
      relative_orbit: 142,
      path: 142,
    }),
    makeScene({
      product_key: "ASF::SLC-BURST::S1_303048_IW2_20260920T100500_VV_BB02-BURST",
      scene_id: "ASF::SLC-BURST::S1_303048_IW2_20260920T100500_VV_BB02-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2026-09-20T10:05:00Z",
      relative_orbit: 142,
      path: 142,
    }),
  ];

  const resolveCalls: Array<{ granuleIds: string[]; referenceGranuleId: string | null }> = [];
  const baseValues: Record<string, number> = {
    "S1_084467_IW2_20260901T100450_VV_AA01-BURST": 0,
    "S1_084467_IW2_20260913T100450_VV_AA02-BURST": 45,
    "S1_084467_IW2_20260925T100450_VV_AA03-BURST": -125,
    "S1_303048_IW2_20260908T100500_VV_BB01-BURST": 0,
    "S1_303048_IW2_20260920T100500_VV_BB02-BURST": -61.9,
  };

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: [],
      active_downloads: [],
    }),
    resolveBaselines: async (granuleIds, refId) => {
      resolveCalls.push({
        granuleIds: [...granuleIds],
        referenceGranuleId: refId ?? null,
      });
      const masterId = refId ?? granuleIds[0];
      const masterBperp = baseValues[masterId] ?? 0;
      const baselines: Record<
        string,
        {
          granule_id: string;
          bperp_m: number;
          center_lat: number;
          center_lon: number;
        }
      > = {};
      for (const gid of granuleIds) {
        baselines[gid] = {
          granule_id: gid,
          bperp_m: Math.round(((baseValues[gid] ?? 0) - masterBperp) * 10) / 10,
          center_lat: 31.86,
          center_lon: 117.28,
        };
      }
      return {
        source: "cmr_state_vectors",
        reference_granule_id: masterId,
        unresolved_ids: [],
        baselines,
      };
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: multiTrackScenes,
      })
    );

    // Wait for CMR Bperp resolution & per-track switcher
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-baseline-stack-switcher") !== null);
      assert.ok(
        view.getByTestId("insar-baseline-source-badge").textContent?.includes("CMR")
      );
      assert.ok(resolveCalls.length >= 1);
    });

    // Click middle date node (2026-09-13) to re-center master Bperp = 0 m
    const midNode = view.getByTestId("baseline-node-2026-09-13");
    fireEvent.click(midNode);
    await waitFor(() => {
      assert.ok(
        resolveCalls.some(
          (c) => c.referenceGranuleId === "S1_084467_IW2_20260913T100450_VV_AA02-BURST"
        )
      );
    });

    // Lower maxPerpBaselineM to 100 m -> filters the |ΔB⊥| = 170 m edge (2026-09-13 -> 2026-09-25)
    fireEvent.change(view.getByTestId("hyp3-max-bperp-m"), { target: { value: "100" } });
    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-perp-filtered-hint") !== null);
    });

    // Switch track stack to Path 142 -> triggers baseline resolution for Path 142
    fireEvent.click(view.getByTestId("baseline-stack-tab-burst:142:ASCENDING:VV"));
    await waitFor(() => {
      assert.ok(
        resolveCalls.some((c) =>
          c.granuleIds.includes("S1_303048_IW2_20260908T100500_VV_BB01-BURST")
        )
      );
    });
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InsarProcessingPage supports dual-orbit a/b comparison, index labels, explicit product inspect, and MintPy workspace prep", async () => {
  const multiTrackScenes: SceneRow[] = [
    makeScene({
      product_key: "ASF::SLC-BURST::S1_084467_IW2_20260901T100450_VV_AA01-BURST",
      scene_id: "ASF::SLC-BURST::S1_084467_IW2_20260901T100450_VV_AA01-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2026-09-01T10:04:50Z",
      relative_orbit: 40,
      path: 40,
    }),
    makeScene({
      product_key: "ASF::SLC-BURST::S1_084467_IW2_20260913T100450_VV_AA02-BURST",
      scene_id: "ASF::SLC-BURST::S1_084467_IW2_20260913T100450_VV_AA02-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2026-09-13T10:04:50Z",
      relative_orbit: 40,
      path: 40,
    }),
    makeScene({
      product_key: "ASF::SLC-BURST::S1_303048_IW2_20260908T100500_VV_BB01-BURST",
      scene_id: "ASF::SLC-BURST::S1_303048_IW2_20260908T100500_VV_BB01-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2026-09-08T10:05:00Z",
      relative_orbit: 142,
      path: 142,
    }),
    makeScene({
      product_key: "ASF::SLC-BURST::S1_303048_IW2_20260920T100500_VV_BB02-BURST",
      scene_id: "ASF::SLC-BURST::S1_303048_IW2_20260920T100500_VV_BB02-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2026-09-20T10:05:00Z",
      relative_orbit: 142,
      path: 142,
    }),
  ];

  const readyJob: Hyp3TrackedJob = {
    deployment: "basic",
    last_synced_at: "2026-11-23T00:00:00Z",
    job: {
      job_id: "job-inspect-1",
      job_type: "INSAR_ISCE_BURST",
      name: "hefei-ws-batch",
      status_code: "SUCCEEDED",
      request_time: "2026-11-23T00:00:00Z",
      expiration_time: "2099-01-01T00:00:00Z",
      credit_cost: 1,
      job_parameters: {},
      files: [
        {
          filename: "S1_303048_IW2_20261031_20261112_VV_INT80_1D30.zip",
          size: 15833684,
          url: "https://d3gm2hf49xd6jj.cloudfront.net/x.zip",
        },
      ],
    },
    local_downloads: {
      "S1_303048_IW2_20261031_20261112_VV_INT80_1D30.zip": {
        saved_path: "/tmp/hyp3/S1_303048_IW2_20261031_20261112_VV_INT80_1D30.zip",
        bytes_written: 15833684,
        downloaded_at: "2026-11-23T00:10:00Z",
        exists_on_disk: true,
        product_manifest: {
          job_type: "INSAR_ISCE_BURST",
          total_entries: 14,
          layers: [],
          missing_required: [],
          degraded_optional: [],
          mintpy_ready: true,
          mintpy_has_conncomp: true,
          valid: true,
        },
      },
    },
  };

  let inspectCalls = 0;
  let prepareCalls = 0;
  let openedWorkspaceDir: string | null = null;

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [readyJob],
      active_downloads: [],
    }),
    resolveBaselines: async (granuleIds) => ({
      source: "cmr_state_vectors",
      reference_granule_id: granuleIds[0],
      unresolved_ids: [],
      baselines: Object.fromEntries(
        granuleIds.map((gid, idx) => [
          gid,
          {
            granule_id: gid,
            bperp_m: idx === 0 ? 0 : -48.5,
            center_lat: 31.86,
            center_lon: 117.28,
          },
        ])
      ),
    }),
    inspectLocalProduct: async (_deployment, jobId, filename) => {
      inspectCalls += 1;
      return {
        job_id: jobId,
        filename,
        saved_path: `/tmp/hyp3/${filename}`,
        file_size_bytes: 15833684,
        reference_date: "20261031",
        secondary_date: "20261112",
        pass_direction: "DESCENDING",
        bperp_m: -61.24,
        heading_deg: -168.4,
        looks: "20x4",
        dem_source: "copernicus",
        unwrapping_type: "snaphu",
        water_mask: true,
        radar_lines: 512,
        radar_samples: 1024,
        quicklook_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
        product_manifest: readyJob.local_downloads[filename].product_manifest,
      };
    },
    prepareMintpyWorkspace: async (req) => {
      prepareCalls += 1;
      return {
        workspace_dir: req.workspace_dir || "/tmp/hyp3/mintpy_hefei-ws-batch",
        unpacked_pair_count: 1,
        total_pair_count: 1,
        valid_bperp_count: 1,
        cfg_path: "/tmp/hyp3/mintpy_hefei-ws-batch/smallbaselineApp.cfg",
        prep_script_path: "/tmp/hyp3/mintpy_hefei-ws-batch/prepare_hyp3_for_mintpy.py",
        bperp_file_path: "/tmp/hyp3/mintpy_hefei-ws-batch/bperp_file.txt",
        plot_script_path: "/tmp/hyp3/mintpy_hefei-ws-batch/plot_baseline_network.py",
        run_script_sh_path: "/tmp/hyp3/mintpy_hefei-ws-batch/run_mintpy.sh",
        run_script_ps1_path: "/tmp/hyp3/mintpy_hefei-ws-batch/run_mintpy.ps1",
        generated_files: ["smallbaselineApp.cfg", "bperp_file.txt", "plot_baseline_network.py"],
        warnings: [],
      };
    },
    openOutputDir: async (_deployment, _jobId, workspaceDir) => {
      openedWorkspaceDir = workspaceDir ?? null;
      return { opened_dir: workspaceDir || "/tmp/hyp3" };
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: multiTrackScenes,
      })
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("baseline-view-dual") !== null);
    });

    // Switch to dual-orbit side-by-side comparison and enable 1..N index labels
    fireEvent.click(view.getByTestId("baseline-view-dual"));
    fireEvent.click(view.getByTestId("baseline-show-indices-toggle"));
    await waitFor(() => {
      const svgText = view.getByTestId("insar-baseline-network-svg").textContent || "";
      assert.ok(svgText.includes("Path 40"));
      assert.ok(svgText.includes("Path 142"));
    });

    // Privacy guard (PRIV-REG-001): switching to internal Cloud Jobs subview must not auto-inspect archives
    fireEvent.click(view.getByTestId("insar-compose-subview-jobs"));
    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-inspect-product-job-inspect-1") !== null);
    });
    assert.equal(inspectCalls, 0);

    // Explicit click inspects archive and renders quicklook + Bperp
    fireEvent.click(view.getByTestId("hyp3-inspect-product-job-inspect-1"));
    await waitFor(() => {
      assert.equal(inspectCalls, 1);
      assert.ok(view.getByTestId("hyp3-inspect-quicklook-job-inspect-1") !== null);
      assert.ok(view.getByTestId("hyp3-inspect-panel-job-inspect-1").textContent?.includes("-61.24 m"));
    });

    // Send to inversion triggers Tab 2 transition cleanly
    fireEvent.click(view.getByTestId("hyp3-send-to-inversion-job-inspect-1"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-prepare-mintpy-workspace-btn") !== null);
    });
    fireEvent.click(view.getByTestId("insar-prepare-mintpy-workspace-btn"));
    await waitFor(() => {
      assert.equal(prepareCalls, 1);
      assert.ok(view.getByTestId("insar-workspace-result-card") !== null);
      assert.ok(
        view.getByTestId("insar-workspace-result-card").textContent?.includes("smallbaselineApp.cfg")
      );
    });

    fireEvent.click(view.getByTestId("insar-open-workspace-dir-btn"));
    await waitFor(() => {
      assert.equal(openedWorkspaceDir, "/tmp/hyp3/mintpy_hefei-ws-batch");
    });
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InsarInversionTab orchestrates full MintPy pipeline, renders pixel time-series curve, applies reversible corrections, and exports", async () => {
  let runPipelineCalls = 0;
  let corrCalls = 0;
  let queryResultCalls = 0;
  let queryPixelCalls = 0;
  let weatherCalls = 0;
  let lastExportFormat = "";

  const readyBatchJob: Hyp3TrackedJob = {
    deployment: "basic",
    last_synced_at: "2026-11-23T08:00:00Z",
    local_project_name: "hefei-sbas-e2e",
    job: {
      job_id: "job-sbas-1",
      job_type: "INSAR_ISCE_BURST",
      name: "eo-deadbeef",
      status_code: "SUCCEEDED",
      request_time: "2026-11-23T07:55:00Z",
      expiration_time: "2026-12-07T00:00:00Z",
      credit_cost: 1,
      job_parameters: {},
      files: [{ filename: "S1_303048_IW2_20261031_20261112_VV_INT80_1D30.zip", size: 15000000, url: "https://example.invalid/1.zip" }],
    },
    local_downloads: {
      "S1_303048_IW2_20261031_20261112_VV_INT80_1D30.zip": {
        saved_path: "/tmp/hyp3/hefei-sbas-e2e/1.zip",
        bytes_written: 15000000,
        downloaded_at: "2026-11-23T08:00:00Z",
        exists_on_disk: true,
        product_manifest: {
          job_type: "INSAR_ISCE_BURST",
          total_entries: 14,
          layers: [],
          missing_required: [],
          degraded_optional: [],
          mintpy_ready: true,
          mintpy_has_conncomp: true,
          valid: true,
        },
      },
    },
  };

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [readyBatchJob],
      active_downloads: [],
    }),
    prepareMintpyWorkspace: async (req) => ({
      workspace_dir: req.workspace_dir || "/tmp/hyp3/mintpy_hefei-sbas-e2e",
      unpacked_pair_count: 5,
      total_pair_count: 5,
      valid_bperp_count: 5,
      cfg_path: "/tmp/hyp3/mintpy_hefei-sbas-e2e/smallbaselineApp.cfg",
      prep_script_path: "/tmp/hyp3/mintpy_hefei-sbas-e2e/prepare_hyp3_for_mintpy.py",
      bperp_file_path: "/tmp/hyp3/mintpy_hefei-sbas-e2e/bperp_file.txt",
      plot_script_path: "/tmp/hyp3/mintpy_hefei-sbas-e2e/plot_baseline_network.py",
      run_script_sh_path: "/tmp/hyp3/mintpy_hefei-sbas-e2e/run_mintpy.sh",
      run_script_ps1_path: "/tmp/hyp3/mintpy_hefei-sbas-e2e/run_mintpy.ps1",
      generated_files: ["smallbaselineApp.cfg"],
      warnings: [],
    }),
  });

  setInsarMintpyTestAdapterForTests({
    runPipeline: async (req) => {
      runPipelineCalls += 1;
      return {
        run_id: "run-1",
        workspace_dir: req.workspace_dir,
        mintpy_dir: `${req.workspace_dir}/mintpy`,
        state: "completed",
        stages: [
          { step: "load_data", status: "completed", fingerprint: "a1", duration_ms: 1200, skipped_cached: false, finished_at: "2026-11-23T08:01:00Z" },
          { step: "invert_network", status: "completed", fingerprint: "a2", duration_ms: 2400, skipped_cached: false, finished_at: "2026-11-23T08:01:03Z" },
          { step: "correct_troposphere", status: "completed", fingerprint: "a3", duration_ms: 500, skipped_cached: false, finished_at: "2026-11-23T08:01:04Z" },
        ],
        cfg_path: `${req.workspace_dir}/mintpy/smallbaselineApp.cfg`,
        updated_at: "2026-11-23T08:01:03Z",
        logs_tail: ["invert_network completed"],
      };
    },
    getRunStatus: async (ws) => ({
      run_id: "run-1",
      workspace_dir: ws,
      mintpy_dir: `${ws}/mintpy`,
      state: "completed",
      stages: [],
      cfg_path: `${ws}/mintpy/smallbaselineApp.cfg`,
      updated_at: "2026-11-23T08:01:03Z",
      logs_tail: [],
    }),
    applyCorrections: async (req) => {
      corrCalls += 1;
      return {
        ok: true,
        deramp: req.deramp ?? "linear",
        troposphere: req.troposphere ?? "no",
        rms_before_mean_mm: 8.4,
        rms_after_mean_mm: 3.1,
        warnings:
          req.troposphere === "height_correlation"
            ? ["高程相关大气改正无法区分对流层分层延迟与真实地形相关形变"]
            : [],
      };
    },
    queryResult: async () => {
      queryResultCalls += 1;
      return {
        ok: true,
        preview_png_path: "/tmp/hyp3/mintpy_hefei-sbas-e2e/mintpy/derived/velocity_preview.png",
        preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
        shape: [100, 120],
        crs_epsg: 32650,
        bounds_latlon: [31.7, 117.1, 31.95, 117.4],
        dates: ["20261019", "20261031", "20261112", "20261124"],
        stats: { min_mm_yr: -14.2, max_mm_yr: 9.8, mean_mm_yr: -1.1, p98_abs_mm_yr: 12.5 },
      };
    },
    queryPixel: async (req) => {
      queryPixelCalls += 1;
      return {
        ok: true,
        status: "ok",
        row: req.row ?? 50,
        col: req.col ?? 60,
        lat: 31.86,
        lon: 117.28,
        reference_date: "20261019",
        velocity_mm_yr: -8.5,
        temporal_coherence: 0.94,
        fit_rms_mm: 1.2,
        dates: ["20261019", "20261031", "20261112", "20261124"],
        raw_mm: [0.0, -2.5, -4.9, -7.8],
        corrected_mm: [0.0, -2.1, -4.3, -6.9],
        fitted_mm: [0.1, -2.2, -4.5, -6.8],
      };
    },
    checkTransitWeather: async (req) => {
      weatherCalls += 1;
      return {
        ok: true,
        latitude: req.latitude,
        longitude: req.longitude,
        flagged_dates: [],
        summary_note: "共检查 4 个过境日期，无强降水。",
        samples: req.dates.map((d) => ({
          date: d,
          precipitation_mm: 0.0,
          temperature_mean_c: 15.0,
          wind_speed_max_kmh: 12.0,
          atmospheric_risk: "clear_or_low_risk",
        })),
      };
    },
    exportResult: async (req) => {
      lastExportFormat = req.format;
      return { ok: true, format: req.format, output_path: req.output_path, size_bytes: 65536 };
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        focusTabRequest: { tab: "inversion", nonce: 1 },
        onOpenAccountSettings: () => {},
      })
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-03-view") !== null);
      assert.ok(view.getByTestId("insar-inversion-batch-hefei-sbas-e2e") !== null);
    });

    fireEvent.click(view.getByTestId("insar-step03-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-04-view") !== null);
      assert.ok(view.getByTestId("insar-run-mintpy-pipeline-btn") !== null);
    });

    fireEvent.click(view.getByTestId("insar-tropo-method-select"));
    fireEvent.click(view.getByRole("option", { name: "高程相关经验法" }));
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.equal(runPipelineCalls, 1);
      assert.equal(corrCalls, 1);
      assert.equal(queryResultCalls, 1);
      assert.equal(queryPixelCalls, 1);
      // Phase 1: completion stays on Step 04 with the quality summary + CTA; no forced auto-jump.
      assert.ok(view.getByTestId("insar-module-04-view") !== null);
      assert.equal(view.queryByTestId("insar-module-05-view"), null);
      assert.ok(view.getByTestId("insar-step04-completion-summary") !== null);
      assert.ok(view.getByTestId("insar-step04-elapsed") !== null);
      assert.ok(view.getByTestId("insar-step04-next-btn") !== null);
      assert.equal(view.getByTestId("insar-pipeline-step-correct_troposphere").getAttribute("data-step-state"), "completed");
      assert.ok(view.getByTestId("insar-pipeline-step-correct_troposphere").textContent?.includes("高程相关经验法"));
    });

    fireEvent.click(view.getByTestId("insar-step04-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-05-view") !== null);
      assert.ok(view.getByTestId("insar-mintpy-result-panel") !== null);
      assert.ok(view.getByTestId("insar-pixel-timeseries-svg") !== null);
      assert.ok(view.getByTestId("insar-rms-summary-badge").textContent?.includes("8.40 → 3.10 mm"));
    });

    // The pipeline-selected troposphere mode is locked in results; reapplying corrections keeps it.
    assert.equal((view.getByTestId("insar-tropo-select") as HTMLButtonElement).disabled, true);
    assert.ok(view.getByTestId("insar-tropo-select").textContent?.includes("高程相关经验法"));
    fireEvent.click(view.getByTestId("insar-apply-corrections-btn"));
    await waitFor(() => {
      assert.equal(corrCalls, 2);
      assert.equal(queryResultCalls, 2);
      assert.equal(queryPixelCalls, 2);
      assert.ok(view.getByTestId("insar-corrections-warning-banner") !== null);
    });

    fireEvent.click(view.getByTestId("insar-check-weather-btn"));
    await waitFor(() => {
      assert.equal(weatherCalls, 1);
      assert.ok(view.getByTestId("insar-weather-report-card") !== null);
    });

    fireEvent.click(view.getByTestId("insar-export-gpkg-btn"));
    await waitFor(() => {
      assert.equal(lastExportFormat, "gpkg");
      assert.ok(view.getByTestId("insar-last-export-badge") !== null);
    });
  } finally {
    setInsarMintpyTestAdapterForTests(null);
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InSAR commercial workbench shows chronological tabs, smart MintPy-ready job handoff, lat/lon jump, pin-compare, and epoch table", async () => {
  const queriedCoords: Array<{ lat?: number; lon?: number; row?: number; col?: number }> = [];
  const sampleJob: Hyp3TrackedJob = {
    deployment: "basic",
    local_project_name: "hefei-commercial-batch",
    last_synced_at: "2026-11-24T00:00:00Z",
    local_downloads: {
      "S1AA_20261019T101300_20261031T101300_VVP012_INT40_G_ueF_1234.zip": {
        saved_path: "/tmp/hyp3/S1AA_20261019T101300_20261031T101300_VVP012_INT40_G_ueF_1234.zip",
        bytes_written: 52428800,
        downloaded_at: "2026-11-24T00:01:00Z",
        exists_on_disk: true,
        product_manifest: {
          job_type: "INSAR_ISCE_BURST",
          total_entries: 8,
          layers: [],
          missing_required: [],
          degraded_optional: [],
          mintpy_ready: true,
          mintpy_has_conncomp: true,
          valid: true,
        },
      },
    },
    job: {
      job_id: "job-commercial-1",
      name: "hefei-commercial-batch",
      job_type: "INSAR_ISCE_BURST",
      status_code: "SUCCEEDED",
      job_parameters: {},
      files: [
        {
          filename: "S1AA_20261019T101300_20261031T101300_VVP012_INT40_G_ueF_1234.zip",
          size: 52428800,
          url: "https://example.invalid/s1.zip",
        },
      ],
    },
  };

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [sampleJob],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => ({
      user: { user_id: "sar-user", credits_per_month: 8000, remaining_credits: 5000 },
      costs: {
        rtc_gamma_by_resolution: { "30": 5, "20": 15, "10": 60 },
        insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
        insar_isce_burst_cost: 1,
        insar_isce_multi_burst_by_looks: {},
      },
      costs_from_server: true,
    }),
    prepareMintpyWorkspace: async (req) => ({
      workspace_dir: req.workspace_dir || "/tmp/hyp3/mintpy_hefei-commercial-batch",
      unpacked_pair_count: 1,
      total_pair_count: 1,
      valid_bperp_count: 1,
      cfg_path: "/tmp/hyp3/mintpy_hefei-commercial-batch/smallbaselineApp.cfg",
      prep_script_path: "/tmp/hyp3/mintpy_hefei-commercial-batch/prepare_hyp3_for_mintpy.py",
      bperp_file_path: "/tmp/hyp3/mintpy_hefei-commercial-batch/bperp_file.txt",
      plot_script_path: "/tmp/hyp3/mintpy_hefei-commercial-batch/plot_baseline_network.py",
      run_script_sh_path: "/tmp/hyp3/mintpy_hefei-commercial-batch/run_mintpy.sh",
      run_script_ps1_path: "/tmp/hyp3/mintpy_hefei-commercial-batch/run_mintpy.ps1",
      generated_files: ["smallbaselineApp.cfg"],
      warnings: [],
    }),
  });

  setInsarMintpyTestAdapterForTests({
    runPipeline: async (req) => ({
      run_id: "run-2",
      workspace_dir: req.workspace_dir,
      mintpy_dir: `${req.workspace_dir}/mintpy`,
      state: "completed",
      stages: [
        {
          step: "load_data",
          status: "completed",
          fingerprint: "b1",
          duration_ms: 800,
          skipped_cached: true,
          finished_at: "2026-11-24T00:02:00Z",
        },
        {
          step: "invert_network",
          status: "completed",
          fingerprint: "b2",
          duration_ms: 1400,
          skipped_cached: false,
          finished_at: "2026-11-24T00:02:02Z",
        },
      ],
      cfg_path: `${req.workspace_dir}/mintpy/smallbaselineApp.cfg`,
      timeseries_base_sha256: "abcdef1234567890",
      updated_at: "2026-11-24T00:02:02Z",
      logs_tail: ["ok"],
    }),
    getRunStatus: async (ws) => ({
      run_id: "run-2",
      workspace_dir: ws,
      mintpy_dir: `${ws}/mintpy`,
      state: "completed",
      stages: [
        {
          step: "load_data",
          status: "completed",
          fingerprint: "b1",
          duration_ms: 800,
          skipped_cached: true,
          finished_at: "2026-11-24T00:02:00Z",
        },
        {
          step: "invert_network",
          status: "completed",
          fingerprint: "b2",
          duration_ms: 1400,
          skipped_cached: false,
          finished_at: "2026-11-24T00:02:02Z",
        },
      ],
      cfg_path: `${ws}/mintpy/smallbaselineApp.cfg`,
      timeseries_base_sha256: "abcdef1234567890",
      updated_at: "2026-11-24T00:02:02Z",
      logs_tail: ["ok"],
    }),
    applyCorrections: async (req) => ({
      ok: true,
      deramp: req.deramp ?? "linear",
      troposphere: req.troposphere ?? "no",
      rms_before_mean_mm: 5.2,
      rms_after_mean_mm: 2.1,
      warnings: [],
    }),
    queryResult: async () => ({
      ok: true,
      preview_png_path: "/tmp/hyp3/mintpy_hefei-commercial-batch/mintpy/derived/velocity_preview.png",
      preview_png_data_url: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
      shape: [20, 20],
      crs_epsg: 32650,
      bounds_latlon: [31.7, 117.1, 32.0, 117.5],
      reference_y: 10,
      reference_x: 10,
      reference_lat: 31.85,
      reference_lon: 117.26,
      dates: ["20261019", "20261031", "20261112"],
      stats: {
        min_mm_yr: -25,
        max_mm_yr: 25,
        mean_mm_yr: 0.4,
        p98_abs_mm_yr: 25,
        valid_sampled_pixels: 320,
      },
    }),
    queryPixel: async (req) => {
      queriedCoords.push({ lat: req.lat, lon: req.lon, row: req.row, col: req.col });
      if (typeof req.lat === "number" && typeof req.lon === "number") {
        return {
          ok: true,
          status: "ok",
          row: 14,
          col: 15,
          lat: req.lat,
          lon: req.lon,
          reference_date: "20261019",
          velocity_mm_yr: -14.2,
          velocity_std_mm_yr: 1.1,
          temporal_coherence: 0.91,
          fit_rms_mm: 0.9,
          dates: ["20261019", "20261031", "20261112"],
          raw_mm: [0.0, -4.5, -9.1],
          corrected_mm: [0.0, -4.2, -8.7],
          fitted_mm: [0.0, -4.3, -8.7],
        };
      }
      return {
        ok: true,
        status: "ok",
        row: req.row ?? 8,
        col: req.col ?? 9,
        lat: 31.85,
        lon: 117.26,
        reference_date: "20261019",
        velocity_mm_yr: 2.1,
        velocity_std_mm_yr: 0.7,
        temporal_coherence: 0.95,
        fit_rms_mm: 0.6,
        dates: ["20261019", "20261031", "20261112"],
        raw_mm: [0.0, 0.5, 1.1],
        corrected_mm: [0.0, 0.4, 1.0],
        fitted_mm: [0.0, 0.5, 1.0],
      };
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: burstScenes.slice(0, 2),
        onOpenAccountSettings: () => {},
      })
    );

    // 1. Single vertical five-step rail with no conflicting two-stage top toggle.
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-compose-subview-plan") !== null);
      assert.ok(view.getByTestId("insar-module-05-btn") !== null);
    });
    assert.equal(view.queryByTestId("insar-tab-compose"), null);
    assert.equal(view.queryByTestId("insar-tab-inversion"), null);
    assert.equal(view.queryByTestId("insar-open-cloud-jobs-btn"), null);
    assert.ok(view.getByTestId("hyp3-preflight-summary") !== null);
    assert.ok(view.getByTestId("insar-compose-subview-track") !== null);

    // 2. Switch to internal Cloud Jobs subview inside InSAR ①: smart ready batches banner & parsed pair date chip appear
    fireEvent.click(view.getByTestId("insar-compose-subview-jobs"));
    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-ready-batches-banner") !== null);
      assert.ok(
        view.getByTestId("hyp3-file-pair-dates-job-commercial-1").textContent?.includes("2026-10-19")
      );
      assert.ok(
        view.getByTestId("hyp3-file-pair-dates-job-commercial-1").textContent?.includes("12d")
      );
    });

    // 3. Hand off batch to Phase II (03 -> 04 -> 05) -> verify slim runtime status strip & run MintPy pipeline
    fireEvent.click(view.getByTestId("hyp3-ready-batch-send-hefei-commercial-batch"));
    await waitFor(() => {
      assert.equal(view.getByTestId("insar-module-03-btn").getAttribute("data-active"), "true");
      assert.ok(view.getByTestId("insar-module-03-view") !== null);
    });

    fireEvent.click(view.getByTestId("insar-step03-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-04-view") !== null);
      assert.equal(view.queryByTestId("insar-runtime-status-strip"), null);
      assert.ok(view.getByTestId("insar-run-mintpy-pipeline-btn") !== null);
    });

    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      // Phase 1: completion stays on Step 04; the explicit CTA opens Step 05.
      assert.ok(view.getByTestId("insar-module-04-view") !== null);
      assert.ok(view.getByTestId("insar-step04-completion-summary") !== null);
    });
    fireEvent.click(view.getByTestId("insar-step04-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-05-view") !== null);
      assert.ok(view.getByTestId("insar-mintpy-result-panel") !== null);
      assert.ok(view.getByTestId("insar-velocity-ref-marker") !== null);
    });

    // 4. Pin initial pixel for multi-curve comparison
    fireEvent.click(view.getByTestId("insar-pin-pixel-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-pinned-chip-1") !== null);
    });

    // 5. Coordinate jump via lat, lon input
    fireEvent.change(view.getByTestId("insar-coord-jump-input"), {
      target: { value: "31.86, 117.28" },
    });
    fireEvent.click(view.getByTestId("insar-coord-jump-btn"));
    await waitFor(() => {
      assert.equal(
        queriedCoords.some((c) => Math.abs((c.lat ?? 0) - 31.86) < 0.01 && Math.abs((c.lon ?? 0) - 117.28) < 0.01),
        true
      );
      assert.ok(view.getByTestId("insar-pixel-timeseries-svg") !== null);
    });

    // 6. Toggle epoch data table & fit-model segmented pill data-active attribute
    fireEvent.click(view.getByTestId("insar-fit-seasonal-btn"));
    assert.equal(view.getByTestId("insar-fit-seasonal-btn").getAttribute("data-active"), "true");

    fireEvent.click(view.getByTestId("insar-toggle-ts-table-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-pixel-data-table") !== null);
    });

  } finally {
    setInsarMintpyTestAdapterForTests(null);
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("Phase 2: InsarInversionTab reads unified IFGProductManifest, imports local dir, verifies warnings, removes non-destructively, and runs MintPy", async () => {
  const { InsarInversionTab } = await import("./InsarInversionTab.tsx");
  let manifestListCalls = 0;
  let verifyCalls = 0;
  let removeCalls = 0;
  let prepCalls = 0;
  let runCalls = 0;
  let lastPreparedStackId = "";
  let lastRunInputDir = "";

  const hyp3Stack: IfgStackSummary = {
    stack_id: "hyp3:basic:hefei-manifest",
    name: "hefei-manifest",
    source_kind: "hyp3",
    source_deployment: "basic",
    root_dir: "/data/hyp3/hefei-manifest",
    workspace_dir: null,
    product_count: 1,
    ready_product_count: 1,
    missing_path_count: 0,
    incomplete_layer_count: 0,
    corrupt_count: 0,
    total_bytes: 52428800,
    has_conncomp_all: true,
    has_lv_phi_any: true,
    epoch_dates: ["20260913", "20260925"],
    duplicate_pair_warnings: [],
    job_types: ["INSAR_ISCE_BURST"],
    geometry_status: "ready",
    geometry_detail: null,
    crs_epsg: 32650,
    common_bounds: [500000, 3500000, 560000, 3560000],
    needs_clip_align: false,
    mintpy_ready: true,
    warnings: [],
    products: [
      {
        product_id: "hyp3:basic:j1:abcd1234",
        stack_id: "hyp3:basic:hefei-manifest",
        source_kind: "hyp3",
        display_name: "S1_20260913_20260925.zip",
        original_zip_path: "/data/hyp3/hefei-manifest/S1_20260913_20260925.zip",
        unpacked_dir: null,
        checksum_sha256: "aabbccdd11223344",
        size_bytes: 52428800,
        date1: "20260913",
        date2: "20260925",
        temporal_baseline_days: 12,
        job_type: "INSAR_ISCE_BURST",
        source_job_id: "j1",
        source_deployment: "basic",
        source_batch_name: "hefei-manifest",
        bperp_m: 15.0,
        layers: {
          unw_phase: true,
          corr: true,
          dem: true,
          lv_theta: true,
          lv_phi: true,
          conncomp: true,
          water_mask: false,
          wrapped_phase: true,
          metadata_txt: true,
          missing_required: [],
          missing_optional: [],
          mintpy_ready: true,
        },
        disk_status: "ready",
        original_zip_exists: true,
        unpacked_dir_exists: false,
        status_detail: null,
        registered_at: "2026-11-24T00:00:00Z",
        last_verified_at: "2026-11-24T00:00:00Z",
      },
    ],
    created_at: "2026-11-24T00:00:00Z",
    updated_at: "2026-11-24T00:00:00Z",
  };

  const localStack: IfgStackSummary = {
    ...hyp3Stack,
    stack_id: "local:local999",
    name: "imported-local-clipped",
    source_kind: "local_dir",
    source_deployment: null,
    root_dir: "/data/local/imported_clipped",
    products: [
      {
        ...hyp3Stack.products[0],
        product_id: "local:p1",
        stack_id: "local:local999",
        source_kind: "local_dir",
        display_name: "S1_20261007_20261019",
        original_zip_path: null,
        unpacked_dir: "/data/local/imported_clipped/S1_20261007_20261019",
        original_zip_exists: false,
        unpacked_dir_exists: true,
      },
    ],
  };

  setIfgManifestTestAdapterForTests({
    listManifests: async () => {
      manifestListCalls += 1;
      await new Promise((r) => setTimeout(r, 15));
      return {
        stacks: [hyp3Stack, { ...hyp3Stack, stack_id: "hyp3:basic:second-batch", name: "second-batch" }],
        manifest_path: "/app_data/ifg_product_manifest.v1.json",
        reconciled_hyp3_count: 1,
      };
    },
    importLocalDir: async () => localStack,
    verifyStack: async (req) => {
      verifyCalls += 1;
      assert.equal(req.check_checksums, true);
      return {
        ...localStack,
        missing_path_count: 1,
        ready_product_count: 0,
        geometry_status: "no_overlap",
        mintpy_ready: false,
        warnings: ["各干涉对之间没有空间公共重叠区域，请检查区域或移除无关干涉对"],
      };
    },
    removeStack: async (sid) => {
      removeCalls += 1;
      return sid === localStack.stack_id;
    },
    prepareWorkspace: async (req) => {
      prepCalls += 1;
      lastPreparedStackId = req.stack_id;
      return {
        stack_id: req.stack_id,
        effective_input_dir: "/data/local/imported_clipped",
        workspace_dir: "/data/local/imported_clipped/mintpy_imported-local-clipped",
        unpacked_pair_count: 1,
        total_pair_count: 1,
        valid_bperp_count: 1,
        cfg_path: "/data/local/imported_clipped/mintpy_imported-local-clipped/smallbaselineApp.cfg",
        prep_script_path: "/data/local/imported_clipped/mintpy_imported-local-clipped/prepare_hyp3_for_mintpy.py",
        bperp_file_path: "/data/local/imported_clipped/mintpy_imported-local-clipped/bperp_file.txt",
        plot_script_path: "/data/local/imported_clipped/mintpy_imported-local-clipped/plot_baseline_network.py",
        run_script_sh_path: "/data/local/imported_clipped/mintpy_imported-local-clipped/run_mintpy.sh",
        run_script_ps1_path: "/data/local/imported_clipped/mintpy_imported-local-clipped/run_mintpy.ps1",
        generated_files: ["smallbaselineApp.cfg"],
        warnings: [],
      };
    },
  });

  setInsarMintpyTestAdapterForTests({
    runPipeline: async (req) => {
      runCalls += 1;
      lastRunInputDir = req.input_dir;
      return {
        run_id: "run-phase2-local",
        workspace_dir: req.workspace_dir,
        mintpy_dir: `${req.workspace_dir}/mintpy`,
        state: "completed",
        stages: [
          {
            step: "invert_network",
            status: "completed",
            fingerprint: "p2test",
            duration_ms: 15,
            skipped_cached: false,
            finished_at: "2026-11-24T00:01:00Z",
          },
        ],
        cfg_path: `${req.workspace_dir}/smallbaselineApp.cfg`,
        updated_at: "2026-11-24T00:01:00Z",
        logs_tail: [],
      };
    },
    applyCorrections: async () => ({ ok: true, temporal_coherence_threshold: 0.6 }),
    queryResult: async () => ({
      status: "ok",
      shape: [2, 2],
      num_dates: 2,
      dates: ["20261007", "20261019"],
      ref_date: "20261007",
      valid_pixel_count: 4,
      velocity_stats: { min_mm_yr: -5, max_mm_yr: 5, mean_mm_yr: 0 },
      velocity_preview: {
        data_url: "data:image/png;base64,iVBORw0KGgo=",
        vmin_mm_yr: -5,
        vmax_mm_yr: 5,
        width: 2,
        height: 2,
      },
    }),
    queryPixel: async () => ({
      status: "ok",
      row: 1,
      col: 1,
      dates: ["20261007", "20261019"],
      displacements_raw_mm: [0, -1],
      displacements_corrected_mm: [0, -1],
      velocity_mm_yr: -1,
    }),
  });

  let latestSelected: string | null = "second-batch";
  function StatefulHarness() {
    const [selectedBatch, setSelectedBatch] = React.useState<string | null>("second-batch");
    return React.createElement(InsarInversionTab, {
      active: true,
      deployment: "basic",
      jobs: [],
      selectedBatchName: selectedBatch,
      onSelectBatchName: (n) => {
        latestSelected = n;
        setSelectedBatch(n);
      },
      inspectExternalGisOverride: async () => ({
        installed: true,
        conda_environments: [
          { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
        ],
      }),
    });
  }
  try {
    const view = render(React.createElement(StatefulHarness));

    await waitFor(() => {
      assert.equal(manifestListCalls, 1);
      assert.ok(view.getByTestId("insar-inversion-batch-hefei-manifest") !== null);
      assert.ok(view.getByTestId("insar-inversion-batch-second-batch") !== null);
      assert.equal(latestSelected, "second-batch");
    });

    // Import local dir -> becomes active unified stack -> run MintPy via ifgManifestPrepareWorkspace
    fireEvent.click(view.getByTestId("insar-manifest-import-btn"));
    fireEvent.change(view.getByTestId("insar-manifest-import-path-input"), {
      target: { value: "/data/local/imported_clipped" },
    });
    fireEvent.click(view.getByTestId("insar-manifest-import-submit-btn"));

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-inversion-batch-imported-local-clipped") !== null);
    });

    fireEvent.click(view.getByTestId("insar-step03-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-run-mintpy-pipeline-btn") !== null);
    });

    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.equal(prepCalls, 1);
      assert.equal(lastPreparedStackId, localStack.stack_id);
      assert.equal(runCalls, 1);
      assert.equal(lastRunInputDir, "/data/local/imported_clipped");
      assert.ok(view.getByTestId("insar-step04-completion-summary") !== null);
    });
    fireEvent.click(view.getByTestId("insar-step04-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-mintpy-result-panel") !== null);
    });

    // Switch back to standalone Step 03 Manifest Audit -> Re-verify -> surfaces no_overlap & missing-path warning banner
    fireEvent.click(view.getByTestId("insar-standalone-step-03"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-manifest-verify-btn") !== null);
    });
    fireEvent.click(view.getByTestId("insar-manifest-verify-btn"));
    await waitFor(() => {
      assert.equal(verifyCalls, 1);
      assert.ok(view.getByTestId("insar-manifest-warning-banner") !== null);
      assert.ok(
        view.getByTestId("insar-manifest-warning-banner").textContent?.includes("空间公共重叠区域")
      );
    });

    // Verify Step 04 Run CTA is now disabled due to manifest readiness errors
    fireEvent.click(view.getByTestId("insar-standalone-step-04"));
    await waitFor(() => {
      assert.equal((view.getByTestId("insar-run-mintpy-pipeline-btn") as HTMLButtonElement).disabled, true);
    });

    // Switch back to Step 03 -> Remove stack cleanly -> card disappears, hefei-manifest stays
    fireEvent.click(view.getByTestId("insar-standalone-step-03"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-manifest-remove-btn") !== null);
    });
    fireEvent.click(view.getByTestId("insar-manifest-remove-btn"));
    await waitFor(() => {
      assert.equal(removeCalls, 1);
      assert.ok(view.queryByTestId("insar-inversion-batch-imported-local-clipped") === null);
      assert.ok(view.getByTestId("insar-inversion-batch-hefei-manifest") !== null);
    });
  } finally {
    setIfgManifestTestAdapterForTests(null);
    setInsarMintpyTestAdapterForTests(null);
    cleanup();
  }
});

test("InsarInversionTab renders live AG-UI-style pipeline events and distinguishes displacement_product stacks", async () => {
  let resolveRun!: (val: {
    run_id: string;
    workspace_dir: string;
    mintpy_dir: string;
    state: string;
    stages: Array<{
      step: string;
      status: string;
      fingerprint: string;
      duration_ms: number;
      skipped_cached: boolean;
      finished_at: string;
    }>;
    cfg_path: string;
    updated_at: string;
    logs_tail: string[];
  }) => void;

  const hyp3Stack: IfgStackSummary = {
    stack_id: "hyp3:basic:live-evts",
    name: "live-evts",
    source_kind: "hyp3",
    product_family: "interferogram_stack",
    source_deployment: "basic",
    root_dir: "/data/hyp3/live-evts",
    workspace_dir: "/data/hyp3/live-evts/mintpy_ws",
    product_count: 1,
    ready_product_count: 1,
    missing_path_count: 0,
    incomplete_layer_count: 0,
    corrupt_count: 0,
    total_bytes: 1024,
    has_conncomp_all: true,
    has_lv_phi_any: true,
    epoch_dates: ["20260913", "20260925"],
    duplicate_pair_warnings: [],
    job_types: ["INSAR_ISCE_BURST"],
    geometry_status: "ready",
    geometry_detail: null,
    crs_epsg: 32650,
    common_bounds: [500000, 3500000, 560000, 3560000],
    needs_clip_align: false,
    mintpy_ready: true,
    warnings: [],
    products: [],
    created_at: "2026-11-24T00:00:00Z",
    updated_at: "2026-11-24T00:00:00Z",
  };

  const egmsStack: IfgStackSummary = {
    ...hyp3Stack,
    stack_id: "local:egms-eu",
    name: "egms-eu",
    source_kind: "egms",
    product_family: "displacement_product",
    source_deployment: null,
    root_dir: "/data/egms_eu",
    workspace_dir: null,
    mintpy_ready: false,
    warnings: ["包含 EGMS L2A Basic（局部参考点相对 LOS 位移点）"],
  };

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [hyp3Stack, egmsStack],
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
    }),
    prepareWorkspace: async () => ({
      stack_id: hyp3Stack.stack_id,
      effective_input_dir: "/data/hyp3/live-evts",
      workspace_dir: "/data/hyp3/live-evts/mintpy_ws",
      unpacked_pair_count: 1,
      total_pair_count: 1,
      valid_bperp_count: 1,
      cfg_path: "/data/hyp3/live-evts/mintpy_ws/smallbaselineApp.cfg",
      prep_script_path: "/data/hyp3/live-evts/mintpy_ws/prepare.py",
      bperp_file_path: "/data/hyp3/live-evts/mintpy_ws/bperp.txt",
      plot_script_path: "/data/hyp3/live-evts/mintpy_ws/plot.py",
      run_script_sh_path: "/data/hyp3/live-evts/mintpy_ws/run.sh",
      run_script_ps1_path: "/data/hyp3/live-evts/mintpy_ws/run.ps1",
      generated_files: ["smallbaselineApp.cfg"],
      warnings: [],
    }),
  });

  setInsarMintpyTestAdapterForTests({
    runPipeline: () =>
      new Promise((resolve) => {
        resolveRun = resolve;
      }),
    applyCorrections: async () => ({
      ok: true,
      streaming_mode: "in_memory",
      deramp: "linear",
      troposphere: "no",
      topographic_residual: true,
      temporal_coherence_threshold: 0.6,
      rms_before_mean_mm: 2.0,
      rms_after_mean_mm: 1.0,
      valid_pixel_count: 100,
      warnings: [],
    }),
    queryResult: async () => ({
      ok: true,
      velocity_h5_path: "/data/hyp3/live-evts/mintpy_ws/mintpy/derived/velocity_corrected.h5",
      timeseries_h5_path: "/data/hyp3/live-evts/mintpy_ws/mintpy/derived/timeseries_corrected.h5",
      preview_png_path: "/data/hyp3/live-evts/mintpy_ws/mintpy/derived/velocity_preview.png",
      preview_png_data_url: "data:image/png;base64,NATIVE",
      map_overlay_png_data_url: "data:image/png;base64,WARPED3857",
      map_overlay_bounds_latlon: [31.7, 117.1, 31.9, 117.3],
      map_overlay_crs: "EPSG:3857",
      map_overlay_alignment_mode: "gdal_warp_epsg3857",
      map_overlay_alignment_error_m: {
        rms_m: 11.2,
        max_m: 24.5,
        pixel_size_m: 80,
        control_point_count: 25,
        roundtrip_exact_count: 25,
      },
      provenance: {
        engine: "MintPy",
        engine_version: "1.6.1",
        algorithm: "SBAS",
      },
      shape: [4, 4],
      unit: "mm/yr",
      los_sign: "positive_toward_satellite",
      bounds_latlon: [31.7, 117.1, 31.9, 117.3],
      dates: ["20260913", "20260925"],
      bperp_m: [0, 15],
      stats: { min_mm_yr: -2, max_mm_yr: 2, mean_mm_yr: 0, p98_abs_mm_yr: 2, valid_sampled_pixels: 16 },
    }),
    queryPixel: async () => ({
      ok: true,
      status: "ok",
      row: 2,
      col: 2,
      lat: 31.8,
      lon: 117.2,
      unit: "mm",
      los_sign: "positive_toward_satellite",
      reference_date: "20260913",
      velocity_mm_yr: 0,
      velocity_std_mm_yr: 0.2,
      fitted_velocity_mm_yr: 0,
      temporal_coherence: 0.9,
      dem_height_m: 30,
      fit_model: "linear",
      fit_rms_mm: 0.1,
      dates: ["20260913", "20260925"],
      raw_mm: [0, 0],
      corrected_mm: [0, 0],
      fitted_mm: [0, 0],
      residual_mm: [0, 0],
    }),
  });

  const pushedToMap: any[] = [];
  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        focusTabRequest: { tab: "inversion", nonce: 1 },
        onOpenAccountSettings: () => {},
        onPushToMap: (layer) => {
          pushedToMap.push(layer);
        },
        inspectExternalGisOverride: async () => ({
          installed: true,
          conda_environments: [
            { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
          ],
        }),
      })
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-inversion-batch-live-evts") !== null);
      const egmsCard = view.getByTestId("insar-inversion-batch-egms-eu");
      assert.ok(egmsCard.textContent?.includes("EGMS"));
      assert.ok(egmsCard.textContent?.includes("已反演形变产品"));
    });

    fireEvent.click(view.getByTestId("insar-step03-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-run-mintpy-pipeline-btn") !== null);
    });

    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.equal(typeof resolveRun, "function");
    });

    emitLocalDesktopHostEvent("insar:pipeline-event", {
      type: "run_started",
      run_id: "run-live-1",
      workspace_dir: "/data/hyp3/live-evts/mintpy_ws",
      total_steps: 5,
      timestamp: "2026-11-27T01:00:00Z",
    });
    emitLocalDesktopHostEvent("insar:pipeline-event", {
      type: "step_started",
      run_id: "run-live-1",
      workspace_dir: "/data/hyp3/live-evts/mintpy_ws",
      step: "load_data",
      step_index: 1,
      timestamp: "2026-11-27T01:00:01Z",
    });
    emitLocalDesktopHostEvent("insar:pipeline-event", {
      type: "activity_delta",
      run_id: "run-live-1",
      workspace_dir: "/data/hyp3/live-evts/mintpy_ws",
      step: "load_data",
      log_lines: ["streaming live MintPy output line"],
      timestamp: "2026-11-27T01:00:02Z",
    });

    await waitFor(() => {
      const card = view.getByTestId("insar-pipeline-status-card");
      const loadStep = view.getByTestId("insar-pipeline-step-load_data");
      assert.equal(loadStep.getAttribute("data-step-state"), "running");
      assert.ok(!loadStep.textContent?.includes("load_data"));
      assert.ok(card.textContent?.includes("streaming live MintPy output line"));
    });

    resolveRun({
      run_id: "run-live-1",
      workspace_dir: "/data/hyp3/live-evts/mintpy_ws",
      mintpy_dir: "/data/hyp3/live-evts/mintpy_ws/mintpy",
      state: "completed",
      stages: [
        {
          step: "load_data",
          status: "completed",
          fingerprint: "fp1",
          duration_ms: 120,
          skipped_cached: false,
          finished_at: "2026-11-27T01:00:03Z",
        },
      ],
      cfg_path: "/data/hyp3/live-evts/mintpy_ws/mintpy/smallbaselineApp.cfg",
      updated_at: "2026-11-27T01:00:03Z",
      logs_tail: ["streaming live MintPy output line"],
    });

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-step04-completion-summary") !== null);
    });
    fireEvent.click(view.getByTestId("insar-step04-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-mintpy-result-panel") !== null);
    });

    fireEvent.click(view.getByTestId("insar-push-to-map-btn"));
    assert.equal(pushedToMap.length, 1);
    assert.equal(pushedToMap[0].overlayCrs, "EPSG:3857");
    assert.equal(pushedToMap[0].pngDataUrl, "data:image/png;base64,WARPED3857");
    assert.equal(pushedToMap[0].provenance.engineVersion, "1.6.1");
  } finally {
    setIfgManifestTestAdapterForTests(null);
    setInsarMintpyTestAdapterForTests(null);
    cleanup();
  }
});

test("InsarProcessingPage INSAR_GAMMA applies time-series output preset and toggles compose right inspector + status bar", async () => {
  const slcScenes: SceneRow[] = [
    makeScene({
      product_key: "ASF::SLC::S1A_IW_SLC__1SDV_20250101T100000_050000_0001",
      scene_id: "ASF::SLC::S1A_IW_SLC__1SDV_20250101T100000_050000_0001",
      file_name: "S1A_IW_SLC__1SDV_20250101T100000_20250101T100027_050000_060000_AAAA.zip",
      product_type: "SLC",
      processing_level: "SLC",
      acquisition_datetime: "2025-01-01T10:00:00Z",
    }),
    makeScene({
      product_key: "ASF::SLC::S1A_IW_SLC__1SDV_20250113T100000_050175_0002",
      scene_id: "ASF::SLC::S1A_IW_SLC__1SDV_20250113T100000_050175_0002",
      file_name: "S1A_IW_SLC__1SDV_20250113T100000_20250113T100027_050175_060100_BBBB.zip",
      product_type: "SLC",
      processing_level: "SLC",
      acquisition_datetime: "2025-01-13T10:00:00Z",
    }),
  ];
  let submittedJobs: Hyp3NewJobRequest[] = [];

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => ({
      user: { user_id: "sar-user", credits_per_month: 8000, remaining_credits: 5000 },
      costs: {
        rtc_gamma_by_resolution: { "30": 5 },
        insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
        insar_isce_burst_cost: 1,
        insar_isce_multi_burst_by_looks: {},
      },
      costs_from_server: true,
    }),
    submitJobs: async (_dep, jobs) => {
      submittedJobs = jobs;
      return {
        submitted_jobs: [],
        total_credits_estimated: 10,
        partial_error: null,
        failed_from_index: null,
      };
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: slcScenes,
        onOpenAccountSettings: () => {},
      })
    );

    await waitFor(() => {
      assert.ok(view.queryByTestId("hyp3-mintpy-preset-btn") !== null);
      assert.ok(view.queryByTestId("insar-compose-status-bar") !== null);
      assert.ok(view.queryByTestId("insar-compose-right-pane") !== null);
    });

    fireEvent.click(view.getByTestId("hyp3-mintpy-preset-btn"));
    fireEvent.click(view.getByTestId("hyp3-submit-jobs-btn"));

    await waitFor(() => {
      assert.equal(submittedJobs.length, 1);
      const params = submittedJobs[0].job_parameters as Record<string, unknown>;
      assert.equal(params.include_dem, true);
      assert.equal(params.include_inc_map, true);
      assert.equal(params.include_look_vectors, true);
      assert.equal(params.include_displacement_maps, true);
    });

    fireEvent.click(view.getByTestId("insar-compose-subview-plan"));
    fireEvent.click(view.getByTestId("insar-compose-toggle-right-btn"));
    assert.ok(view.queryByTestId("insar-compose-right-pane") === null);
    fireEvent.click(view.getByTestId("insar-compose-toggle-right-btn"));
    assert.ok(view.queryByTestId("insar-compose-right-pane") !== null);
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("Hyp3JobsPanel groups jobs by project batch with collapsible ledger headers and status bar", async () => {
  const jobs: Hyp3TrackedJob[] = [
    {
      deployment: "basic",
      last_synced_at: "2026-12-03T01:00:00Z",
      local_project_name: "batch-alpha",
      job: {
        job_id: "job-a1",
        job_type: "INSAR_ISCE_BURST",
        name: "batch-alpha",
        status_code: "SUCCEEDED",
        credit_cost: 1,
        job_parameters: {},
        files: [{ filename: "a1.zip", size: 2048, url: "https://hyp3-demo.s3.us-west-2.amazonaws.com/a1.zip" }],
      },
      local_downloads: {},
    },
    {
      deployment: "basic",
      last_synced_at: "2026-12-03T01:00:00Z",
      local_project_name: "batch-beta",
      job: {
        job_id: "job-b1",
        job_type: "INSAR_GAMMA",
        name: "batch-beta",
        status_code: "RUNNING",
        credit_cost: 10,
        job_parameters: {},
        files: [],
      },
      local_downloads: {},
    },
  ];

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs,
      active_downloads: [],
    }),
  });

  try {
    const view = render(React.createElement(Hyp3JobsPanel, { active: true, hideHeader: true }));
    await waitFor(() => {
      assert.ok(view.queryByTestId("hyp3-jobs-batch-group-batch-alpha") !== null);
      assert.ok(view.queryByTestId("hyp3-jobs-batch-group-batch-beta") !== null);
      assert.ok(view.queryByTestId("hyp3-job-card-job-a1") !== null);
      // Phase 1: the duplicate deployment selector / quota badge lives only in the page top bar.
      assert.equal(view.queryByTestId("hyp3-panel-deployment-select"), null);
      const statusBar = view.getByTestId("hyp3-jobs-status-bar");
      assert.ok(statusBar.textContent?.includes("2 个批次"));
    });

    fireEvent.click(view.getByTestId("hyp3-jobs-batch-toggle-batch-alpha"));
    assert.ok(view.queryByTestId("hyp3-job-card-job-a1") === null);
    assert.ok(view.queryByTestId("hyp3-job-card-job-b1") !== null);

    fireEvent.click(view.getByTestId("hyp3-jobs-batch-toggle-batch-alpha"));
    assert.ok(view.queryByTestId("hyp3-job-card-job-a1") !== null);
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InsarProcessingPage v2 renders insar-env-status-panel, greys out prerequisite-missing modules, and exposes Agent smart select CTA", async () => {
  let agentSelectTriggered = false;
  let openSettingsCount = 0;

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "unconfigured",
      prefs: {
        deployment: "basic",
        default_output_dir: "/tmp/hyp3",
        anonymize_remote_job_name: true,
        auto_download_succeeded: false,
      },
      jobs: [],
      active_downloads: [],
    }),
  });

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
      stacks: [],
    }),
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        onOpenAccountSettings: () => {
          openSettingsCount += 1;
        },
        onOpenRuntimeSettings: () => {
          openSettingsCount += 1;
        },
        onGoToAgent: () => {
          agentSelectTriggered = true;
        },
        inspectExternalGisOverride: async () => ({
          installed: false,
          conda_environments: [],
        }),
      })
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-env-status-panel") !== null);
      assert.ok(view.getByTestId("insar-env-setup-earthdata-btn") !== null);
      assert.ok(view.getByTestId("insar-env-setup-mintpy-btn") !== null);
      assert.equal(view.getByTestId("insar-module-03-btn").getAttribute("data-prereq-missing"), null);
      assert.equal(view.getByTestId("insar-module-04-btn").getAttribute("data-prereq-missing"), "true");
      assert.equal(view.getByTestId("insar-module-05-btn").getAttribute("data-prereq-missing"), "true");
      assert.ok(view.getByTestId("hyp3-go-agent-select-btn") !== null);
    });

    fireEvent.click(view.getByTestId("insar-env-setup-earthdata-btn"));
    fireEvent.click(view.getByTestId("insar-env-setup-mintpy-btn"));
    assert.equal(openSettingsCount, 2);

    fireEvent.click(view.getByTestId("hyp3-go-agent-select-btn"));
    assert.equal(agentSelectTriggered, true);
  } finally {
    setIfgManifestTestAdapterForTests(null);
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("Step 4 sends all five tropo modes with default unwrap no and keeps the GACOS shortcut", async () => {
  const { InsarInversionTab } = await import("./InsarInversionTab.tsx");
  const prepared: IfgPrepareWorkspaceRequest[] = [];
  const pipelineRequests: InsarPipelineRunRequest[] = [];
  const stack: IfgStackSummary = {
    stack_id: "stack-tropo",
    name: "batch-tropo",
    source_kind: "hyp3",
    source_deployment: "basic",
    root_dir: "/data/batch-tropo",
    workspace_dir: null,
    product_count: 1,
    ready_product_count: 1,
    missing_path_count: 0,
    incomplete_layer_count: 0,
    corrupt_count: 0,
    total_bytes: 1024,
    has_conncomp_all: true,
    has_lv_phi_any: false,
    epoch_dates: ["20240101", "20240113"],
    duplicate_pair_warnings: [],
    job_types: ["INSAR_GAMMA"],
    geometry_status: "ready",
    geometry_detail: null,
    crs_epsg: 32611,
    common_bounds: [500000, 4200000, 500100, 4200100],
    needs_clip_align: false,
    mintpy_ready: true,
    warnings: [],
    products: [],
    created_at: "2024-01-01T00:00:00Z",
    updated_at: "2024-01-01T00:00:00Z",
  };
  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
      stacks: [stack],
    }),
    prepareWorkspace: async (request) => {
      prepared.push(request);
      return {
        stack_id: request.stack_id,
        effective_input_dir: "/data/batch-tropo",
        workspace_dir: request.workspace_dir || "/workspace/batch-tropo",
        unpacked_pair_count: 1,
        total_pair_count: 1,
        valid_bperp_count: 1,
        cfg_path: "/workspace/batch-tropo/smallbaselineApp.cfg",
        prep_script_path: "/workspace/batch-tropo/prepare_hyp3_for_mintpy.py",
        bperp_file_path: "/workspace/batch-tropo/bperp_file.txt",
        plot_script_path: "/workspace/batch-tropo/plot_baseline_network.py",
        run_script_sh_path: "/workspace/batch-tropo/run_mintpy.sh",
        run_script_ps1_path: "/workspace/batch-tropo/run_mintpy.ps1",
        generated_files: ["smallbaselineApp.cfg"],
        warnings: [],
      };
    },
  });
  setInsarMintpyTestAdapterForTests({
    runPipeline: async (request) => {
      pipelineRequests.push(request);
      return {
        run_id: `run-${pipelineRequests.length}`,
        workspace_dir: request.workspace_dir,
        mintpy_dir: `${request.workspace_dir}/mintpy`,
        state: "completed",
        stages: [],
        cfg_path: `${request.workspace_dir}/mintpy/smallbaselineApp.cfg`,
        updated_at: "2024-01-01T00:00:00Z",
        logs_tail: [],
      };
    },
    applyCorrections: async (request) => ({
      ok: true,
      deramp: request.deramp ?? "linear",
      troposphere: request.troposphere ?? "no",
      warnings: [],
    }),
    queryResult: async () => ({
      ok: true,
      shape: [2, 2],
      crs_epsg: 32611,
      bounds_latlon: [38.0, -123.0, 38.1, -122.9],
      dates: ["20240101", "20240113"],
      stats: { min_mm_yr: -1, max_mm_yr: 1, mean_mm_yr: 0, p98_abs_mm_yr: 1 },
    }),
  });
  let gacosOpens = 0;
  const renderTab = () => (
    <InsarInversionTab
      active
      controlledByParent
      activeSubStep="04"
      deployment="basic"
      jobs={[]}
      selectedBatchName={null}
      onSelectBatchName={() => {}}
      inspectExternalGisOverride={async () => ({
        installed: true,
        conda_environments: [
          { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
        ],
      })}
      onOpenGacosRequest={() => {
        gacosOpens += 1;
      }}
    />
  );
  try {
    const view = render(renderTab());
    await waitFor(() => assert.ok(view.getByTestId("insar-tropo-method-select")));
    assert.ok(view.getByTestId("insar-unwrap-method-select").textContent?.includes("关闭"));
    const modes = [
      ["pyaps", "PyAPS · ERA5"],
      ["opera", "OPERA"],
      ["gacos", "GACOS"],
      ["height_correlation", "高程相关经验法"],
      ["no", "关闭"],
    ] as const;
    for (const [index, [method, label]] of modes.entries()) {
      if (index > 0) view.rerender(renderTab());
      await waitFor(() => assert.ok(view.getByTestId("insar-tropo-method-select")));
      fireEvent.click(view.getByTestId("insar-tropo-method-select"));
      fireEvent.click(view.getByRole("option", { name: label }));
      if (method === "gacos") {
        assert.ok(view.getByText(/自动重投影到 WGS84/));
        fireEvent.click(view.getByTestId("insar-open-gacos-request-btn"));
      }
      fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
      await waitFor(() => assert.equal(pipelineRequests.length, index + 1));
      if (index === 0) await waitFor(() => assert.equal(prepared.length, 1));
      assert.equal(pipelineRequests[index].params?.tropo_method, method);
      assert.equal(pipelineRequests[index].params?.troposphere, method);
    }
    assert.equal(prepared[0].tropo_method, "pyaps");
    assert.equal(prepared[0].use_gacos, false);
    assert.equal(prepared[0].unwrap_error_method, "no");
    assert.equal(gacosOpens, 1);
  } finally {
    setInsarMintpyTestAdapterForTests(null);
    setIfgManifestTestAdapterForTests(null);
    cleanup();
  }
});

test("InsarProcessingPage v2 enforces one-module-one-canvas isolation across steps 01-05, sidebar toggle, and explicit-CTA Step 05 completion", async () => {
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: {
        deployment: "basic",
        default_output_dir: "/tmp/hyp3",
        anonymize_remote_job_name: true,
        auto_download_succeeded: false,
      },
      jobs: [],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => ({
      user: { user_id: "v2-user", credits_per_month: 8000, remaining_credits: 5000 },
      costs: {
        rtc_gamma_by_resolution: { "30": 5, "20": 15, "10": 60 },
        insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
        insar_isce_burst_cost: 1,
        insar_isce_multi_burst_by_looks: {},
      },
      costs_from_server: true,
    }),
  });

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
      stacks: [
        {
          stack_id: "stack-vertical-1",
          name: "hefei-vertical",
          source_kind: "hyp3",
          product_family: "interferogram_stack",
          source_deployment: "basic",
          root_dir: "/data/hyp3/hefei-vertical",
          workspace_dir: "/data/hyp3/hefei-vertical/mintpy_ws",
          product_count: 3,
          ready_product_count: 3,
          incomplete_layer_count: 0,
          missing_path_count: 0,
          corrupt_count: 0,
          mintpy_ready: true,
          has_conncomp_all: true,
          has_lv_phi_any: false,
          epoch_dates: ["20260913", "20261031"],
          duplicate_pair_warnings: [],
          job_types: ["INSAR_ISCE_BURST"],
          crs_epsg: 32650,
          common_bounds: [500000, 3500000, 560000, 3560000],
          needs_clip_align: false,
          geometry_status: "ready",
          geometry_detail: null,
          total_bytes: 4096,
          warnings: [],
          products: [],
          created_at: "2026-12-04T00:00:00Z",
          updated_at: "2026-12-04T00:00:00Z",
        },
      ],
    }),
    prepareWorkspace: async () => ({
      stack_id: "stack-vertical-1",
      workspace_dir: "/data/hyp3/hefei-vertical/mintpy_ws",
      effective_input_dir: "/data/hyp3/hefei-vertical",
      used_clipped_dir: false,
      auto_clipped: false,
      prepared_pair_count: 3,
      mintpy_cfg_path: "/data/hyp3/hefei-vertical/mintpy_ws/mintpy/smallbaselineApp.cfg",
      load_cmd: "smallbaselineApp.py --start load_data",
      warnings: [],
    }),
  });

  setInsarMintpyTestAdapterForTests({
    runPipeline: async () => ({
      run_id: "run-v2-1",
      workspace_dir: "/data/hyp3/hefei-vertical/mintpy_ws",
      mintpy_dir: "/data/hyp3/hefei-vertical/mintpy_ws/mintpy",
      state: "completed",
      stages: [
        {
          step: "load_data",
          status: "completed",
          fingerprint: "f1",
          duration_ms: 80,
          skipped_cached: true,
          finished_at: "2026-12-04T00:01:00Z",
        },
      ],
      cfg_path: "/data/hyp3/hefei-vertical/mintpy_ws/mintpy/smallbaselineApp.cfg",
      updated_at: "2026-12-04T00:01:00Z",
      logs_tail: [],
    }),
    applyCorrections: async (req) => ({
      ok: true,
      deramp: req.deramp ?? "linear",
      troposphere: req.troposphere ?? "no",
      rms_before_mean_mm: 6.2,
      rms_after_mean_mm: 2.4,
      warnings: [],
    }),
    queryResult: async () => ({
      ok: true,
      preview_png_path: "/data/hyp3/hefei-vertical/mintpy_ws/mintpy/derived/velocity_preview.png",
      preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      shape: [4, 4],
      crs_epsg: 32650,
      bounds_latlon: [31.7, 117.1, 31.95, 117.4],
      dates: ["20260913", "20261031"],
      stats: { min_mm_yr: -8.5, max_mm_yr: 2.1, mean_mm_yr: -1.4, p98_abs_mm_yr: 7.9 },
    }),
    queryPixel: async (req) => ({
      ok: true,
      status: "ok",
      row: req.row ?? 2,
      col: req.col ?? 2,
      lat: 31.8,
      lon: 117.2,
      reference_date: "20260913",
      velocity_mm_yr: -4.2,
      temporal_coherence: 0.88,
      fit_rms_mm: 0.4,
      dates: ["20260913", "20261031"],
      raw_mm: [0, -1.2],
      corrected_mm: [0, -1.1],
      fitted_mm: [0, -1.0],
    }),
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        onOpenAccountSettings: () => {},
        assistantBridgeOverride: {
          channelsGet: async () => [{
            id: "integration-openai",
            display_name: "Integration",
            protocol: "openai_chat_completions",
            base_url: "https://example.invalid/v1",
            model: "integration-model",
            models: [{ id: "integration-model", input_types: ["text"], reasoning_levels: [] }],
            key_ready: true,
            is_default: true,
          }],
        },
        inspectExternalGisOverride: async () => ({
          installed: true,
          conda_environments: [
            { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
          ],
        }),
      })
    );

    // 1. Starts cleanly on Step 01 with the Phase 3 top horizontal stepper (no left 240px sidebar)
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-workflow-stepper") !== null);
      assert.equal(view.queryByTestId("insar-workflow-sidebar"), null);
      assert.ok(view.getByTestId("insar-compose-subview-plan") !== null);
      assert.ok(view.getByTestId("insar-compose-subview-jobs") !== null);
      assert.ok(view.getByTestId("insar-module-03-btn") !== null);
      assert.ok(view.getByTestId("insar-module-04-btn") !== null);
      assert.ok(view.getByTestId("insar-module-05-btn") !== null);
      assert.ok(view.getByTestId("insar-env-status-panel") !== null);
    });

    // 2. Step 02 Cloud Jobs shows only Jobs canvas
    fireEvent.click(view.getByTestId("insar-compose-subview-jobs"));
    await waitFor(() => {
      assert.equal(view.getByTestId("insar-compose-subview-jobs").getAttribute("data-active"), "true");
      assert.ok(view.getByTestId("hyp3-jobs-panel") !== null);
      assert.ok(view.queryByTestId("insar-module-03-view") === null);
      assert.ok(view.queryByTestId("insar-module-04-view") === null);
    });

    // 3. Step 03 Stack Audit renders ONLY 03 view with collapsed secondary scripts
    fireEvent.click(view.getByTestId("insar-module-03-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-03-view") !== null);
      assert.ok(view.queryByTestId("insar-module-04-view") === null);
      assert.ok(view.queryByTestId("insar-module-05-view") === null);
      assert.equal((view.getByTestId("insar-secondary-scripts-details") as HTMLDetailsElement).open, false);
    });

    // 4. Advance 03 -> 04 shows ONLY 04 with the 7-stage vertical MintPy spine
    fireEvent.click(view.getByTestId("insar-step03-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-04-view") !== null);
      assert.ok(view.queryByTestId("insar-module-03-view") === null);
      assert.ok(view.queryByTestId("insar-module-05-view") === null);
      assert.ok(view.getByTestId("insar-pipeline-vertical-steps") !== null);
      assert.ok(view.getByTestId("insar-pipeline-step-load_data") !== null);
      assert.ok(view.getByTestId("insar-pipeline-step-invert_network") !== null);
    });

    // Page -> real production snapshot -> Floating must agree that both
    // Earthdata and MintPy are ready (the snapshot has no synthetic `ready`).
    fireEvent.click(view.getByTestId("insar-assistant-trigger"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-assistant-status-capsule") !== null);
      assert.equal(view.queryByTestId("insar-assistant-no-model-banner"), null);
      assert.equal(
        view.getByTestId("insar-assistant-status-capsule").getAttribute("data-tone"),
        "ready",
      );
    });
    fireEvent.click(view.getByTestId("insar-assistant-trigger"));

    // 5. Running MintPy completes and stays on Step 04 with the quality summary + CTA
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-04-view") !== null);
      assert.equal(view.queryByTestId("insar-module-05-view"), null);
      assert.ok(view.getByTestId("insar-step04-completion-summary") !== null);
      assert.ok(view.getByTestId("insar-step04-next-btn") !== null);
    });
    fireEvent.click(view.getByTestId("insar-step04-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-05-view") !== null);
      assert.ok(view.getByTestId("insar-mintpy-result-panel") !== null);
    });

    // 6. Jump cleanly back to Step 01 from persistent rail
    fireEvent.click(view.getByTestId("insar-compose-subview-plan"));
    await waitFor(() => {
      assert.equal(view.getByTestId("insar-compose-subview-plan").getAttribute("data-active"), "true");
      assert.ok(view.queryByTestId("insar-module-05-view") === null);
    });
  } finally {
    setInsarMintpyTestAdapterForTests(null);
    setIfgManifestTestAdapterForTests(null);
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("Hyp3JobsPanel propagates synced jobs and account to the parent callbacks", async () => {
  const syncedJobs: Hyp3TrackedJob[] = [
    {
      deployment: "basic",
      last_synced_at: "2026-12-03T01:00:00Z",
      local_project_name: "batch-sync",
      job: {
        job_id: "job-sync",
        job_type: "INSAR_GAMMA",
        name: "batch-sync",
        status_code: "RUNNING",
        credit_cost: 1,
        job_parameters: {},
        files: [],
      },
      local_downloads: {},
    },
  ];
  const account: Hyp3AccountAndCosts = {
    user: { user_id: "u", credits_per_month: 100, remaining_credits: 7 },
    costs: {
      rtc_gamma_by_resolution: { "30": 5 },
      insar_gamma_by_looks: { "20x4": 10 },
      insar_isce_burst_cost: 2,
      insar_isce_multi_burst_by_looks: {},
    },
    costs_from_server: true,
  };

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [],
      active_downloads: [],
    }),
    syncJobs: async () => ({ jobs: syncedJobs, truncated: false, synced_at: "2026-12-03T01:00:00Z" }),
    refreshAccountAndCosts: async () => account,
  });

  const jobUpdates: Hyp3TrackedJob[][] = [];
  const accountUpdates: Array<Hyp3AccountAndCosts | null> = [];
  try {
    const view = render(
      React.createElement(Hyp3JobsPanel, {
        active: true,
        onJobsChange: (jobs) => jobUpdates.push(jobs),
        onAccountChange: (next) => accountUpdates.push(next),
      }),
    );
    await waitFor(() => assert.ok(view.getByTestId("hyp3-sync-jobs-btn")));
    fireEvent.click(view.getByTestId("hyp3-sync-jobs-btn"));
    await waitFor(() =>
      assert.ok(jobUpdates.some((jobs) => jobs.some((item) => item.job.job_id === "job-sync"))),
    );
    await waitFor(() =>
      assert.ok(accountUpdates.some((next) => next?.user.remaining_credits === 7)),
    );
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("InsarInversionTab reports real stack readiness and pair/epoch counts, never faking from a name", async () => {
  const { InsarInversionTab } = await import("./InsarInversionTab.tsx");
  type Summary = {
    activeStackName: string | null;
    stackReady: boolean;
    epochCount: number;
    pairCount: number;
  };
  const makeStack = (overrides: Partial<IfgStackSummary>): IfgStackSummary => ({
    stack_id: "stack",
    name: "stack",
    source_kind: "hyp3",
    source_deployment: "basic",
    root_dir: "/data/stack",
    workspace_dir: null,
    product_count: 0,
    ready_product_count: 0,
    missing_path_count: 0,
    incomplete_layer_count: 0,
    corrupt_count: 0,
    total_bytes: 1,
    has_conncomp_all: true,
    has_lv_phi_any: false,
    epoch_dates: [],
    duplicate_pair_warnings: [],
    job_types: ["INSAR_GAMMA"],
    geometry_status: "ready",
    geometry_detail: null,
    crs_epsg: 32611,
    common_bounds: null,
    needs_clip_align: null,
    mintpy_ready: false,
    warnings: [],
    products: [],
    created_at: "2024-01-01T00:00:00Z",
    updated_at: "2024-01-01T00:00:00Z",
    ...overrides,
  });

  const stacks = [
    makeStack({
      stack_id: "stack-incomplete",
      name: "named-but-incomplete",
      product_count: 3,
      ready_product_count: 0,
      incomplete_layer_count: 2,
      mintpy_ready: false,
      epoch_dates: ["20240101", "20240113", "20240125"],
    }),
    makeStack({
      stack_id: "stack-ready",
      name: "valid-import",
      product_count: 3,
      ready_product_count: 3,
      incomplete_layer_count: 0,
      mintpy_ready: true,
      epoch_dates: ["20240101", "20240113", "20240125"],
    }),
  ];

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
      stacks,
    }),
  });

  const summaries: Summary[] = [];
  const renderTab = (selected: string) =>
    React.createElement(InsarInversionTab, {
      active: true,
      controlledByParent: true,
      activeSubStep: "03" as const,
      deployment: "basic" as const,
      jobs: [],
      selectedBatchName: selected,
      onSelectBatchName: () => {},
      onRuntimeStatusChange: (summary) => summaries.push(summary as unknown as Summary),
      inspectExternalGisOverride: async () => ({
        installed: true,
        conda_environments: [
          { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
        ],
      }),
    });

  try {
    const view = render(renderTab("stack-incomplete"));
    await waitFor(() => {
      const last = summaries[summaries.length - 1];
      assert.ok(last);
      assert.equal(last.activeStackName, "named-but-incomplete");
      assert.equal(last.stackReady, false);
    });

    view.rerender(renderTab("stack-ready"));
    await waitFor(() => {
      const last = summaries[summaries.length - 1];
      assert.equal(last.activeStackName, "valid-import");
      assert.equal(last.stackReady, true);
      assert.equal(last.epochCount, 3);
      assert.equal(last.pairCount, 3);
    });
  } finally {
    setIfgManifestTestAdapterForTests(null);
    cleanup();
  }
});

test("Hyp3JobsPanel does not loop getState when parent callbacks change identity", async () => {
  let getStateCalls = 0;
  const stableJobs: Hyp3TrackedJob[] = [
    {
      deployment: "basic",
      last_synced_at: "2026-12-03T01:00:00Z",
      local_project_name: "batch-loop",
      job: {
        job_id: "job-loop-1",
        job_type: "INSAR_GAMMA",
        name: "batch-loop",
        status_code: "RUNNING",
        credit_cost: 1,
        job_parameters: {},
        files: [],
      },
      local_downloads: {},
    },
  ];
  setHyp3TestAdapter({
    getState: async () => {
      getStateCalls += 1;
      return {
        earthdata_readiness: "ready",
        prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
        jobs: stableJobs,
        active_downloads: [],
      };
    },
  });

  const jobUpdates: Hyp3TrackedJob[][] = [];
  // Harness mirrors the page: onJobsChange updates parent state, which
  // re-renders this component with fresh inline callback identities.
  function Harness() {
    const [, setTick] = React.useState(0);
    return React.createElement(Hyp3JobsPanel, {
      active: true,
      hideHeader: true,
      onJobsChange: (next: Hyp3TrackedJob[]) => {
        jobUpdates.push(next);
        setTick((value) => value + 1);
      },
      onDownloadCompleted: () => {},
    });
  }

  try {
    const view = render(React.createElement(Harness));
    await waitFor(() => assert.ok(jobUpdates.length >= 1));
    await new Promise((resolve) => setTimeout(resolve, 80));
    assert.equal(jobUpdates.length, 1, `jobs reported ${jobUpdates.length} times`);
    assert.ok(getStateCalls <= 3, `getState called ${getStateCalls} times`);
    cleanup();
    void view;
  } finally {
    setHyp3TestAdapter(null);
    cleanup();
  }
});

test("page keeps newest-first real error identities and forwards production readiness to Floating", async () => {
  let accountCalls = 0;
  let failManifest = false;
  const issuedAccountErrors: Array<{ code: string; message: string }> = [];
  const sentContexts: AgentInsarLiveContextSnapshot[] = [];
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => {
      accountCalls += 1;
      const code = `HYP3_ACCOUNT_${accountCalls}`;
      const message = `account failure ${accountCalls}`;
      issuedAccountErrors.push({ code, message });
      throw Object.assign(new Error(message), { code });
    },
  });
  setIfgManifestTestAdapterForTests({
    listManifests: async () => {
      if (failManifest) {
        throw Object.assign(new Error("ISCE manifest rejected"), {
          code: "ISCE_MANIFEST_INVALID",
        });
      }
      return {
        manifest_path: "/tmp/ifg_product_manifest.v1.json",
        reconciled_hyp3_count: 0,
        stacks: [],
      };
    },
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        onOpenAccountSettings: () => {},
        inspectExternalGisOverride: async () => ({
          installed: true,
          conda_environments: [
            { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
          ],
        }),
        assistantBridgeOverride: {
          channelsGet: async () => [{
            id: "errors-openai",
            display_name: "Errors",
            protocol: "openai_chat_completions",
            base_url: "https://example.invalid/v1",
            model: "errors-model",
            models: [{ id: "errors-model", input_types: ["text"], reasoning_levels: [] }],
            key_ready: true,
            is_default: true,
          }],
          disabledItemsGet: async () => ({
            disabled_providers: [],
            disabled_models: [],
            disabled_skills: [],
          }),
          sessionsList: async () => [],
          sessionsCreate: async () => ({ session_id: "errors-session", ephemeral: true }) as never,
          send: async (_sessionId, _text, context) => {
            const insarContext = context?.insar_context;
            assert.ok(insarContext);
            sentContexts.push(insarContext);
            return `errors-run-${sentContexts.length}`;
          },
          streamPoll: async (_sessionId, cursor) => ({
            cursor: cursor + 1,
            events: [{
              seq: cursor + 1,
              kind: "conclusion",
              payload: { run_id: `errors-run-${sentContexts.length}`, text: "ok", claims: [] },
            }],
          }),
          runCancel: async () => true,
        },
      }),
    );

    const waitForAccountError = async (index: number) => {
      await waitFor(() => {
        assert.ok(issuedAccountErrors[index]);
        assert.ok(view.queryByText(issuedAccountErrors[index].message));
      });
    };
    const captureContext = async () => {
      const before = sentContexts.length;
      fireEvent.change(view.getByTestId("insar-assistant-input"), {
        target: { value: "诊断当前错误" },
      });
      fireEvent.click(view.getByTestId("insar-assistant-send-btn"));
      await waitFor(() => assert.equal(sentContexts.length, before + 1));
      await waitFor(() =>
        assert.equal((view.getByTestId("insar-assistant-send-btn") as HTMLButtonElement).disabled, false),
      );
      return sentContexts[sentContexts.length - 1];
    };

    await waitForAccountError(0);
    assert.equal(accountCalls, 1, "the initial mount refreshes the account only once");
    fireEvent.click(view.getByTestId("insar-assistant-trigger"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-assistant-status-capsule"));
      assert.equal(view.queryByTestId("insar-assistant-no-model-banner"), null);
    });
    const firstContext = await captureContext();
    const firstError = firstContext.recent_errors?.[0];
    assert.ok(firstError?.includes("[01/HYP3_ACCOUNT_1]"));
    assert.equal(firstContext.readiness?.earthdata_ready, true);
    assert.equal(firstContext.readiness?.mintpy_ready, true);
    assert.equal(view.getByTestId("insar-assistant-status-capsule").getAttribute("data-tone"), "warning");

    let retainedFirstError: string | undefined;
    for (let index = 1; index < 4; index += 1) {
      fireEvent.click(view.getByTestId("insar-module-03-btn"));
      await waitFor(() => assert.ok(view.queryByTestId("insar-module-03-view")));
      fireEvent.click(view.getByTestId("insar-compose-subview-plan"));
      await waitForAccountError(index);
      assert.equal(accountCalls, index + 1, "each explicit step refresh loads the account once");
      if (index === 1) {
        const secondContext = await captureContext();
        retainedFirstError = secondContext.recent_errors?.[1];
      }
    }

    const newestContext = await captureContext();
    const newestExpected = issuedAccountErrors.slice(-3).reverse();
    assert.equal(newestContext.recent_errors?.length, 3);
    newestExpected.forEach((error, index) => {
      assert.ok(newestContext.recent_errors?.[index]?.startsWith(`[01/${error.code}] `));
      assert.ok(newestContext.recent_errors?.[index]?.includes(error.message));
    });
    assert.equal(
      newestContext.recent_errors?.find((entry) => entry.includes("account failure 1")),
      undefined,
      "the oldest error is evicted",
    );
    assert.equal(
      view.getByTestId("insar-assistant-status-capsule").textContent?.includes(
        issuedAccountErrors[issuedAccountErrors.length - 1].message,
      ),
      true,
      "Assistant drawer labels the truly latest error",
    );

    failManifest = true;
    fireEvent.click(view.getByTestId("insar-module-03-btn"));
    await waitFor(() => assert.ok(view.queryByText("ISCE manifest rejected")));
    const isceContext = await captureContext();
    assert.ok(isceContext.recent_errors?.[0]?.startsWith("[03/ISCE_MANIFEST_INVALID] "));
    assert.ok(isceContext.recent_errors?.[0]?.includes("ISCE manifest rejected"));
    assert.equal(isceContext.readiness?.earthdata_ready, true);
    assert.equal(isceContext.readiness?.mintpy_ready, true);
    assert.equal(isceContext.readiness?.ready, undefined, "production readiness has no synthetic ready flag");
    assert.equal(view.getByTestId("insar-assistant-status-capsule").getAttribute("data-tone"), "warning");

    // Switching steps never mutates the first diagnostic's captured identity.
    assert.equal(retainedFirstError, firstError);
    assert.equal(newestContext.recent_errors?.[0], isceContext.recent_errors?.[1]);
  } finally {
    setHyp3TestAdapter(null);
    setIfgManifestTestAdapterForTests(null);
    cleanup();
  }
});

test("page moves a recurring A→B→A error back to newest and Floating shows A again", async () => {
  const issuedAccountErrors = [
    { code: "HYP3_ACCOUNT_A", message: "account failure A" },
    { code: "HYP3_ACCOUNT_B", message: "account failure B" },
    { code: "HYP3_ACCOUNT_A", message: "account failure A" },
  ];
  let accountCalls = 0;
  const sentContexts: AgentInsarLiveContextSnapshot[] = [];
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => {
      const error = issuedAccountErrors[Math.min(accountCalls, issuedAccountErrors.length - 1)];
      accountCalls += 1;
      throw Object.assign(new Error(error.message), { code: error.code });
    },
  });
  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
      stacks: [],
    }),
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        onOpenAccountSettings: () => {},
        inspectExternalGisOverride: async () => ({
          installed: true,
          conda_environments: [
            { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
          ],
        }),
        assistantBridgeOverride: {
          channelsGet: async () => [{
            id: "recurrence-openai",
            display_name: "Recurrence",
            protocol: "openai_chat_completions",
            base_url: "https://example.invalid/v1",
            model: "recurrence-model",
            models: [{ id: "recurrence-model", input_types: ["text"], reasoning_levels: [] }],
            key_ready: true,
            is_default: true,
          }],
          disabledItemsGet: async () => ({
            disabled_providers: [],
            disabled_models: [],
            disabled_skills: [],
          }),
          sessionsList: async () => [],
          sessionsCreate: async () => ({ session_id: "recurrence-session", ephemeral: true }) as never,
          send: async (_sessionId, _text, context) => {
            const insarContext = context?.insar_context;
            assert.ok(insarContext);
            sentContexts.push(insarContext);
            return `recurrence-run-${sentContexts.length}`;
          },
          streamPoll: async (_sessionId, cursor) => ({
            cursor: cursor + 1,
            events: [{
              seq: cursor + 1,
              kind: "conclusion",
              payload: { run_id: `recurrence-run-${sentContexts.length}`, text: "ok", claims: [] },
            }],
          }),
          runCancel: async () => true,
        },
      }),
    );

    const waitForAccountError = async (index: number) => {
      await waitFor(() => {
        assert.ok(accountCalls > index);
        assert.ok(view.queryByText(issuedAccountErrors[index].message));
      });
    };
    const captureContext = async () => {
      const before = sentContexts.length;
      fireEvent.change(view.getByTestId("insar-assistant-input"), {
        target: { value: "诊断当前错误" },
      });
      fireEvent.click(view.getByTestId("insar-assistant-send-btn"));
      await waitFor(() => assert.equal(sentContexts.length, before + 1));
      await waitFor(() =>
        assert.equal((view.getByTestId("insar-assistant-send-btn") as HTMLButtonElement).disabled, false),
      );
      return sentContexts[sentContexts.length - 1];
    };
    const triggerAccountRefresh = async () => {
      fireEvent.click(view.getByTestId("insar-module-03-btn"));
      await waitFor(() => assert.ok(view.queryByTestId("insar-module-03-view")));
      fireEvent.click(view.getByTestId("insar-compose-subview-plan"));
    };

    await waitForAccountError(0);
    assert.equal(accountCalls, 1, "the initial mount refreshes the account only once");
    fireEvent.click(view.getByTestId("insar-assistant-trigger"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-assistant-status-capsule"));
      assert.equal(view.queryByTestId("insar-assistant-no-model-banner"), null);
    });
    const firstContext = await captureContext();
    assert.ok(firstContext.recent_errors?.[0]?.includes("[01/HYP3_ACCOUNT_A]"));

    await triggerAccountRefresh();
    await waitForAccountError(1);
    assert.equal(accountCalls, 2, "the B refresh is a separate single load");
    const secondContext = await captureContext();
    assert.ok(secondContext.recent_errors?.[0]?.includes("[01/HYP3_ACCOUNT_B]"));
    assert.ok(secondContext.recent_errors?.[1]?.includes("[01/HYP3_ACCOUNT_A]"));

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 5));
    });
    await triggerAccountRefresh();
    await waitForAccountError(2);
    assert.equal(accountCalls, 3, "the recurrent A refresh is a separate single load");
    const recurrentContext = await captureContext();
    assert.equal(recurrentContext.recent_errors?.length, 2);
    assert.ok(recurrentContext.recent_errors?.[0]?.includes("[01/HYP3_ACCOUNT_A]"));
    assert.ok(recurrentContext.recent_errors?.[0]?.includes("account failure A"));
    assert.ok(recurrentContext.recent_errors?.[1]?.includes("[01/HYP3_ACCOUNT_B]"));
    assert.notEqual(
      recurrentContext.recent_errors?.[0],
      firstContext.recent_errors?.[0],
      "a recurrent error receives a fresh occurredAt timestamp",
    );
    const capsule = view.getByTestId("insar-assistant-status-capsule");
    assert.ok(capsule.textContent?.includes("account failure A"));
    assert.ok(!capsule.textContent?.includes("account failure B"));
  } finally {
    setHyp3TestAdapter(null);
    setIfgManifestTestAdapterForTests(null);
    cleanup();
  }
});
