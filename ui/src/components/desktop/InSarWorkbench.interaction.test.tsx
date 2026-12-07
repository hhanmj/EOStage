import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import React, { useState } from "react";
import { act, fireEvent, waitFor } from "@testing-library/react";
import { cleanup, render } from "../../test-utils/render-harness";
import { setCurrentLocale } from "../../i18n";
import type { SceneRow } from "../../shell/api/types";
import type {
  Hyp3Api,
  Hyp3DownloadProgress,
  Hyp3MintpyWorkspaceResult,
  Hyp3PrepareMintpyWorkspaceRequest,
  Hyp3SubmitResponse,
  Hyp3TrackedJob,
} from "../../shell/api/hyp3";
import { InSarWorkbench } from "./InSarWorkbench";

const reference = "S1A_IW_SLC__1SDV_20240101T101121_20240101T101151_001234_001234_ABCD";
const secondary = "S1A_IW_SLC__1SDV_20240113T101121_20240113T101151_001234_001234_ABCD";
const burstReference = "S1_001234_IW1_20240101T101121_VV_1234-5678-BURST";
const burstSecondary = "S1_001234_IW1_20240113T101121_VV_1234-5678-BURST";

function scene(sceneId: string): SceneRow {
  return {
    scene_id: sceneId,
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: "2024-01-01T10:11:21Z",
    absolute_orbit: null,
    relative_orbit: 42,
    path: 42,
    frame: null,
    orbit_direction: "ascending",
    has_url: true,
  };
}

function createApi() {
  const prepareRequests: Hyp3PrepareMintpyWorkspaceRequest[] = [];
  const submitRequests: unknown[] = [];
  const validateRequests: unknown[] = [];
  const result: Hyp3MintpyWorkspaceResult = {
    workspace_dir: "/workspace/mintpy_batch",
    unpacked_pair_count: 1,
    total_pair_count: 1,
    valid_bperp_count: 1,
    cfg_path: "/workspace/mintpy_batch/smallbaselineApp.cfg",
    prep_script_path: "/workspace/mintpy_batch/prepare_hyp3_for_mintpy.py",
    bperp_file_path: "/workspace/mintpy_batch/bperp_file.txt",
    plot_script_path: "/workspace/mintpy_batch/plot_baseline_network.py",
    run_script_sh_path: "/workspace/mintpy_batch/run_mintpy.sh",
    run_script_ps1_path: "/workspace/mintpy_batch/run_mintpy.ps1",
    generated_files: ["smallbaselineApp.cfg", "prepare_hyp3_for_mintpy.py", "run_mintpy.sh", "run_mintpy.ps1"],
    warnings: ["backend warning: water mask absent"],
  };
  const api: Hyp3Api = {
    getState: async () => ({ earthdata_readiness: "ready", prefs: { deployment: "basic", default_output_dir: null, anonymize_remote_job_name: true, auto_download_succeeded: false }, jobs: [], active_downloads: [] }),
    savePrefs: async (prefs) => prefs,
    refreshAccountAndCosts: async () => ({ user: { user_id: "user", job_names: [] }, costs: { rtc_gamma_by_resolution: {}, insar_gamma_by_looks: {}, insar_isce_burst_cost: 1, insar_isce_multi_burst_by_looks: {}, other_costs: {} }, costs_from_server: true }),
    validateJobs: async (_deployment, jobs) => {
      validateRequests.push(jobs);
      return { validation: { normalized_jobs: jobs, per_job_costs: jobs.map(() => 1), total_credits: jobs.length }, server_validated_count: jobs.length };
    },
    submitJobs: async (_deployment, jobs) => {
      submitRequests.push(jobs);
      return {
        submitted_jobs: [],
        confirmed_job_ids: jobs.map((_, index) => `job-${index}`),
        total_credits_estimated: jobs.length,
        partial_error: null,
        failed_from_index: null,
        local_persistence_status: "persisted",
        local_persistence_error: null,
        reconciliation_required: false,
        reconciliation_chunks: [],
      } satisfies Hyp3SubmitResponse;
    },
    syncJobs: async () => ({ jobs: [], truncated: false, synced_at: "2024-01-01T00:00:00Z" }),
    downloadFile: async () => ({ progress: { deployment: "basic", job_id: "job", filename: "file.zip", status: "downloading", bytes_downloaded: 0, total_bytes: 1, speed_bps: 0, local_path: null, error: null, file_saved: false, task_recorded: false }, already_downloaded: false, file_saved: false, task_recorded: false }),
    cancelDownload: async () => true,
    openOutputDir: async (request) => ({ opened_dir: request.workspace_dir ?? "" }),
    resolveBaselines: async () => ({ reference_granule_id: reference, baselines: {}, unresolved_ids: [], source: "test" }),
    inspectLocalProduct: async () => { throw new Error("not used"); },
    prepareMintpyWorkspace: async (request) => {
      prepareRequests.push(request);
      return result;
    },
  };
  return { api, prepareRequests, submitRequests, validateRequests, result };
}

function addScenes(view: ReturnType<typeof render>) {
  fireEvent.click(view.getByRole("button", { name: "导入当前检索选择" }));
  fireEvent.click(view.getByRole("button", { name: /下一步：干涉配对/ }));
}

function deferred<T>() {
  let resolvePromise!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((resolve, rejectPromise) => {
    resolvePromise = resolve;
    reject = rejectPromise;
  });
  return { promise, resolve: (value?: T) => resolvePromise(value as T), reject };
}

test.beforeEach(() => setCurrentLocale("zh-CN"));
test.afterEach(() => cleanup());

test("single-track stepper navigates from scenes through results without native selects or dead engine tabs", async () => {
  const { api } = createApi();
  const view = render(<InSarWorkbench api={api} searchScenes={[scene(reference), scene(secondary)]} />);

  assert.ok(view.getByRole("heading", { name: "Sentinel-1 SLC / Burst 影像" }));
  assert.ok(view.getByTestId("insar-workbench").classList.contains("w-full"));
  const rail = view.getByRole("complementary");
  assert.ok(rail.classList.contains("w-60"));
  assert.ok(rail.classList.contains("shrink-0"));
  assert.ok(rail.classList.contains("border-r"));
  assert.ok(view.getByText("0 景"));
  assert.ok(view.getByText("Basic · 0 对"));
  assert.equal(rail.contains(view.getByRole("main")), false);
  assert.equal(view.getByTestId("insar-step-1").querySelector("svg"), null);
  fireEvent.click(view.getByTestId("insar-step-2"));
  assert.ok(view.getByRole("heading", { name: "干涉配对与 HyP3 提交" }));
  fireEvent.click(view.getByTestId("insar-step-3"));
  assert.ok(view.getByRole("heading", { name: "云端监控与下载" }));
  await waitFor(() => assert.ok(view.getByText("当前批次尚无云端任务。")));
  fireEvent.click(view.getByTestId("insar-step-4"));
  assert.ok(view.getByRole("heading", { name: "MintPy 时序与大气校正" }));
  fireEvent.click(view.getByTestId("insar-step-5"));
  assert.ok(view.getByRole("heading", { name: "结果与脚本" }));
  assert.ok(view.getByText("尚未生成 MintPy 工作区，请先完成第 4 步。"));
  assert.equal(view.container.querySelectorAll("select").length, 0);
  assert.equal(view.queryByRole("tab"), null);
  for (const step of [1, 2, 3, 4]) {
    assert.equal(view.getByTestId(`insar-step-${step}`).querySelector("svg"), null);
  }
});

test("quick and standard presets update parameters and submit the validated real batch payload", async () => {
  const { api, submitRequests, validateRequests } = createApi();
  const view = render(<InSarWorkbench api={api} searchScenes={[scene(reference), scene(secondary)]} />);
  addScenes(view);

  fireEvent.change(view.getByLabelText("批次名称"), { target: { value: "batch-2024" } });
  fireEvent.click(view.getByRole("button", { name: "生成参考干涉对" }));
  fireEvent.click(view.getByRole("button", { name: "快速预览" }));
  assert.equal((view.getByLabelText("Looks（距离 × 方位）") as HTMLInputElement).value, "10x2");
  assert.equal((view.getByLabelText("应用水体掩膜") as HTMLInputElement).checked, false);

  fireEvent.click(view.getByRole("button", { name: "标准 MintPy 时序" }));
  const advancedToggle = view.getByRole("button", { name: "高级参数" });
  fireEvent.click(advancedToggle);
  assert.equal(advancedToggle.getAttribute("aria-expanded"), "true");
  assert.ok(advancedToggle.querySelector("svg")?.classList.contains("rotate-180"));
  fireEvent.click(advancedToggle);
  assert.equal(advancedToggle.getAttribute("aria-expanded"), "false");
  assert.equal((view.getByLabelText("Looks（距离 × 方位）") as HTMLInputElement).value, "20x4");
  assert.equal((view.getByLabelText("应用水体掩膜") as HTMLInputElement).checked, true);

  fireEvent.click(view.getByRole("button", { name: "校验批次" }));
  await waitFor(() => assert.ok(view.getByText(/校验通过/)));
  assert.equal(validateRequests.length, 1);
  fireEvent.click(view.getByRole("button", { name: "提交 1 个任务" }));
  await waitFor(() => assert.ok(view.getByRole("heading", { name: "云端监控与下载" })));
  assert.equal(submitRequests.length, 1);
  const submitted = submitRequests[0] as Array<{ name: string; job_type: string; job_parameters: { looks: string; apply_water_mask: boolean } }>;
  assert.equal(submitted[0].name, "batch-2024");
  assert.equal(submitted[0].job_type, "INSAR_GAMMA");
  assert.equal(submitted[0].job_parameters.looks, "20x4");
  assert.equal(submitted[0].job_parameters.apply_water_mask, true);
});

test("monitor renders real job status and wires single and batch downloads", async () => {
  const { api } = createApi();
  const tracked: Hyp3TrackedJob = {
    deployment: "basic",
    last_synced_at: "2024-01-01T00:00:00Z",
    local_project_name: "batch-2024",
    local_downloads: {},
    job: {
      job_id: "job-1",
      job_type: "INSAR_GAMMA",
      name: "batch-2024",
      status_code: "SUCCEEDED",
      job_parameters: {},
      files: [{ filename: "product.zip", url: "https://example.invalid/product.zip" }],
      browse_images: [],
      thumbnail_images: [],
      logs: [],
    },
  };
  const downloads: Array<[string, string, string, string | null]> = [];
  api.getState = async () => ({ earthdata_readiness: "ready", prefs: { deployment: "basic", default_output_dir: null, anonymize_remote_job_name: true, auto_download_succeeded: false }, jobs: [tracked], active_downloads: [] });
  api.syncJobs = async () => ({ jobs: [tracked], truncated: false, synced_at: "2024-01-01T00:00:00Z" });
  api.downloadFile = async (deployment, jobId, filename, outputDirOverride) => {
    downloads.push([deployment, jobId, filename, outputDirOverride]);
    return { progress: { deployment, job_id: jobId, filename, status: "downloading", bytes_downloaded: 0, total_bytes: 1, speed_bps: 0, local_path: null, error: null, file_saved: false, task_recorded: false }, already_downloaded: false, file_saved: false, task_recorded: false, task_record_error: "task store failed" };
  };
  const view = render(<InSarWorkbench api={api} />);
  fireEvent.click(view.getByTestId("insar-step-2"));
  fireEvent.change(view.getByLabelText("批次名称"), { target: { value: "batch-2024" } });
  fireEvent.click(view.getByTestId("insar-step-3"));
  await waitFor(() => assert.ok(view.getByText("已成功")));
  fireEvent.change(view.getByLabelText("下载目录"), { target: { value: "/downloads" } });
  fireEvent.click(view.getByRole("button", { name: "下载", exact: true }));
  await waitFor(() => assert.equal(downloads.length, 1));
  assert.ok(view.getByText(/task store failed/));
  fireEvent.click(view.getByRole("button", { name: "下载全部成功产物" }));
  await waitFor(() => assert.equal(downloads.length, 2));
  assert.deepEqual(downloads[0], ["basic", "job-1", "product.zip", "/downloads"]);
});

test("directory picker and GACOS request entry are wired to real callbacks", async () => {
  const { api } = createApi();
  let picks = 0;
  let gacosOpens = 0;
  const view = render(
    <InSarWorkbench
      api={api}
      pickDirectory={async () => {
        picks += 1;
        return "/picked/workspace";
      }}
      onOpenGacosRequest={() => {
        gacosOpens += 1;
      }}
    />
  );
  fireEvent.click(view.getByTestId("insar-step-4"));
  assert.ok(view.getByLabelText("MintPy 工作区目录").closest(".grid")?.classList.contains("md:items-end"));
  fireEvent.click(view.getByRole("button", { name: "选择目录" }));
  await waitFor(() => assert.equal((view.getByLabelText("MintPy 工作区目录") as HTMLInputElement).value, "/picked/workspace"));
  assert.equal(picks, 1);

  fireEvent.click(view.getByTestId("insar-tropo-method"));
  fireEvent.click(view.getByRole("option", { name: "GACOS" }));
  fireEvent.click(view.getByRole("button", { name: "打开 GACOS 申请入口" }));
  assert.equal(gacosOpens, 1);
});

test("terminal download snapshots render failed, cancelled, completed, and task-record errors without active controls", async () => {
  const { api } = createApi();
  const tracked: Hyp3TrackedJob = {
    deployment: "basic",
    last_synced_at: "2024-01-01T00:00:00Z",
    local_project_name: "batch-2024",
    local_downloads: {},
    job: {
      job_id: "job-1",
      job_type: "INSAR_GAMMA",
      name: "batch-2024",
      status_code: "SUCCEEDED",
      job_parameters: {},
      files: [
        { filename: "failed.zip", url: "https://example.invalid/failed.zip" },
        { filename: "cancelled.zip", url: "https://example.invalid/cancelled.zip" },
        { filename: "completed.zip", url: "https://example.invalid/completed.zip" },
      ],
      browse_images: [],
      thumbnail_images: [],
      logs: [],
    },
  };
  const terminal: Hyp3DownloadProgress[] = [
    { deployment: "basic", job_id: "job-1", filename: "failed.zip", status: "failed", bytes_downloaded: 10, total_bytes: 100, speed_bps: 0, local_path: null, error: "network failed", file_saved: false, task_recorded: false },
    { deployment: "basic", job_id: "job-1", filename: "cancelled.zip", status: "cancelled", bytes_downloaded: 10, total_bytes: 100, speed_bps: 0, local_path: null, error: null, file_saved: false, task_recorded: false },
    { deployment: "basic", job_id: "job-1", filename: "completed.zip", status: "completed_with_task_error", bytes_downloaded: 100, total_bytes: 100, speed_bps: 0, local_path: "/downloads/completed.zip", error: null, file_saved: true, task_recorded: false, task_record_error: "task store failed" },
  ];
  const retries: string[] = [];
  api.getState = async () => ({ earthdata_readiness: "ready", prefs: { deployment: "basic", default_output_dir: null, anonymize_remote_job_name: true, auto_download_succeeded: false }, jobs: [tracked], active_downloads: terminal });
  api.syncJobs = async () => ({ jobs: [tracked], truncated: false, synced_at: "2024-01-01T00:00:00Z" });
  api.downloadFile = async (_deployment, jobId, filename) => {
    retries.push(`${jobId}:${filename}`);
    return { progress: terminal[0], already_downloaded: false, file_saved: false, task_recorded: false };
  };
  const view = render(<InSarWorkbench api={api} />);
  fireEvent.click(view.getByTestId("insar-step-2"));
  fireEvent.change(view.getByLabelText("批次名称"), { target: { value: "batch-2024" } });
  fireEvent.click(view.getByTestId("insar-step-3"));
  await waitFor(() => assert.ok(view.getByText("network failed")));
  assert.ok(view.getByText(/已取消/));
  assert.ok(view.getByText(/已完成/));
  assert.ok(view.getByText(/task store failed/));
  assert.equal(view.queryByRole("button", { name: "取消下载" }), null);
  const retryButtons = view.getAllByRole("button", { name: "重试" });
  assert.equal(retryButtons.length, 2);
  fireEvent.click(retryButtons[0]);
  await waitFor(() => assert.deepEqual(retries, ["job-1:failed.zip"]));
});

test("partial submission, persistence failure, and reconciliation warnings stay visible on step 3", async () => {
  const { api } = createApi();
  api.submitJobs = async (_deployment, jobs) => ({
    submitted_jobs: [],
    confirmed_job_ids: jobs.map((_, index) => `job-${index}`),
    total_credits_estimated: jobs.length,
    partial_error: "chunk failed",
    failed_from_index: 0,
    local_persistence_status: "failed",
    local_persistence_error: "local store failed",
    reconciliation_required: true,
    reconciliation_chunks: [{ chunk_index: 0, from_index: 0, job_count: 1, remote_names: ["remote"], reason: "unknown" }],
  });
  const view = render(<InSarWorkbench api={api} searchScenes={[scene(reference), scene(secondary)]} />);
  addScenes(view);
  fireEvent.change(view.getByLabelText("批次名称"), { target: { value: "batch-2024" } });
  fireEvent.click(view.getByRole("button", { name: "生成参考干涉对" }));
  fireEvent.click(view.getByRole("button", { name: "校验批次" }));
  await waitFor(() => assert.ok(view.getByText(/校验通过/)));
  fireEvent.click(view.getByRole("button", { name: "提交 1 个任务" }));
  await waitFor(() => assert.ok(view.getByRole("heading", { name: "云端监控与下载" })));
  assert.ok(view.getByText("提交状态需要核对"));
  assert.ok(view.getByText(/chunk failed/));
  assert.ok(view.getByText(/local store failed/));
  assert.ok(view.getByText(/云端提交结果需要对账/));
  assert.ok(view.getByText(/请先刷新云端任务/));
});

test("in-flight submission outcomes survive batch edits and never leave Submit stuck", async () => {
  const { api } = createApi();
  const pendingSubmit = deferred<Hyp3SubmitResponse>();
  api.submitJobs = async () => pendingSubmit.promise;
  const view = render(<InSarWorkbench api={api} searchScenes={[scene(reference), scene(secondary)]} />);
  addScenes(view);
  fireEvent.change(view.getByLabelText("批次名称"), { target: { value: "batch-a" } });
  fireEvent.click(view.getByRole("button", { name: "生成参考干涉对" }));
  fireEvent.click(view.getByRole("button", { name: "校验批次" }));
  await waitFor(() => assert.ok(view.getByText(/校验通过/)));
  fireEvent.click(view.getByRole("button", { name: "提交 1 个任务" }));
  fireEvent.change(view.getByLabelText("批次名称"), { target: { value: "batch-b" } });
  await act(async () => pendingSubmit.resolve({
    submitted_jobs: [],
    confirmed_job_ids: ["job-a"],
    total_credits_estimated: 1,
    partial_error: "batch-a chunk failed",
    failed_from_index: 0,
    local_persistence_status: "failed",
    local_persistence_error: "batch-a local store failed",
    reconciliation_required: true,
    reconciliation_chunks: [{ chunk_index: 0, from_index: 0, job_count: 1, remote_names: ["remote-a"], reason: "unknown" }],
  }));
  assert.ok(view.getByText(/批次 batch-a/));
  assert.ok(view.getByText(/job-a/));
  assert.ok(view.getByText(/batch-a chunk failed/));
  assert.ok(view.getByText(/batch-a local store failed/));
  assert.ok(view.getByText(/云端提交结果需要对账/));
  fireEvent.click(view.getByRole("button", { name: "校验批次" }));
  await waitFor(() => assert.ok(view.getByText(/校验通过/)));
  const submitButton = view.getByRole("button", { name: "提交 1 个任务" }) as HTMLButtonElement;
  assert.equal(submitButton.disabled, false);
  assert.ok(view.getByText(/batch-a chunk failed/));
});

test("deployment changes discard out-of-order validation responses and invalidate prior validation", async () => {
  const { api } = createApi();
  const first = deferred<Awaited<ReturnType<Hyp3Api["validateJobs"]>>>();
  const second = deferred<Awaited<ReturnType<Hyp3Api["validateJobs"]>>>();
  let calls = 0;
  api.validateJobs = async (_deployment, jobs) => {
    calls += 1;
    const pending = calls === 1 ? first : second;
    await pending.promise;
    return { validation: { normalized_jobs: jobs, per_job_costs: jobs.map(() => 1), total_credits: jobs.length }, server_validated_count: jobs.length };
  };
  const view = render(<InSarWorkbench api={api} searchScenes={[scene(reference), scene(secondary)]} />);
  addScenes(view);
  fireEvent.change(view.getByLabelText("批次名称"), { target: { value: "batch-2024" } });
  fireEvent.click(view.getByRole("button", { name: "生成参考干涉对" }));
  fireEvent.click(view.getByRole("button", { name: "校验批次" }));
  fireEvent.click(view.getByTestId("insar-deployment"));
  fireEvent.click(view.getByRole("option", { name: "Plus" }));
  await act(async () => first.resolve());
  assert.equal(view.queryByText(/校验通过/), null);
  fireEvent.click(view.getByRole("button", { name: "校验批次" }));
  await act(async () => second.resolve());
  await waitFor(() => assert.ok(view.getByText(/校验通过/)));
});

test("tropo changes discard out-of-order prepare responses and invalidate prepared workspaces", async () => {
  const { api, result } = createApi();
  const first = deferred<Hyp3MintpyWorkspaceResult>();
  const second = deferred<Hyp3MintpyWorkspaceResult>();
  let calls = 0;
  api.prepareMintpyWorkspace = async () => {
    calls += 1;
    return calls === 1 ? first.promise : second.promise;
  };
  const view = render(<InSarWorkbench api={api} />);
  fireEvent.click(view.getByTestId("insar-step-2"));
  fireEvent.change(view.getByLabelText("批次名称"), { target: { value: "batch-2024" } });
  fireEvent.click(view.getByTestId("insar-step-4"));
  fireEvent.change(view.getByLabelText("MintPy 工作区目录"), { target: { value: "/workspace/mintpy_batch" } });
  fireEvent.click(view.getByRole("button", { name: "生成 MintPy 工作区" }));
  fireEvent.click(view.getByTestId("insar-tropo-method"));
  fireEvent.click(view.getByRole("option", { name: "OPERA" }));
  await act(async () => first.resolve(result));
  assert.equal(view.queryByRole("button", { name: /前往第 5 步查看结果/ }), null);
  fireEvent.click(view.getByRole("button", { name: "生成 MintPy 工作区" }));
  await act(async () => second.resolve(result));
  await waitFor(() => assert.ok(view.getByRole("button", { name: /前往第 5 步查看结果/ })));
});

test("desktop shell keeps the visited InSAR workbench mounted while inactive", () => {
  const source = readFileSync(new URL("./DesktopWorkbench.tsx", import.meta.url), "utf8");
  assert.match(source, /insarVisited/);
  assert.match(source, /active=\{effectivePageRoute === "insar"/);
  assert.match(source, /effectivePageRoute === "insar" && route !== "settings" \? "flex" : "hidden"/);
});

test("GACOS shortcut navigation preserves the mounted InSAR draft and prepared workspace", async () => {
  const { api } = createApi();
  function RouteHarness() {
    const [visible, setVisible] = useState(true);
    return (
      <>
        <button type="button" onClick={() => setVisible(false)}>leave-insar</button>
        <button type="button" onClick={() => setVisible(true)}>return-insar</button>
        <div hidden={!visible}>
          <InSarWorkbench api={api} searchScenes={[scene(reference), scene(secondary)]} onOpenGacosRequest={() => setVisible(false)} />
        </div>
      </>
    );
  }
  const view = render(<RouteHarness />);
  addScenes(view);
  fireEvent.change(view.getByLabelText("批次名称"), { target: { value: "batch-2024" } });
  fireEvent.click(view.getByRole("button", { name: "生成参考干涉对" }));
  fireEvent.click(view.getByTestId("insar-step-4"));
  fireEvent.click(view.getByTestId("insar-tropo-method"));
  fireEvent.click(view.getByRole("option", { name: "GACOS" }));
  fireEvent.change(view.getByLabelText("MintPy 工作区目录"), { target: { value: "/workspace/mintpy_batch" } });
  fireEvent.click(view.getByRole("button", { name: "生成 MintPy 工作区" }));
  await waitFor(() => assert.ok(view.getByRole("button", { name: /前往第 5 步查看结果/ })));
  fireEvent.click(view.getByRole("button", { name: "打开 GACOS 申请入口" }));
  fireEvent.click(view.getByRole("button", { name: "return-insar" }));
  assert.ok(view.getByRole("button", { name: /前往第 5 步查看结果/ }));
  fireEvent.click(view.getByTestId("insar-step-2"));
  assert.equal((view.getByLabelText("批次名称") as HTMLInputElement).value, "batch-2024");
  assert.ok(view.getByText("20240101 → 20240113"));
});

test("Burst mode hides GAMMA-only advanced controls", () => {
  const { api } = createApi();
  const view = render(<InSarWorkbench api={api} searchScenes={[scene(burstReference), scene(burstSecondary)]} />);
  addScenes(view);
  assert.equal(view.queryByRole("button", { name: "高级参数" }), null);
  assert.equal(view.queryByLabelText("相位滤波强度"), null);
});

test("InSAR workbench labels localize into English and Japanese", () => {
  const { api } = createApi();
  setCurrentLocale("en");
  const english = render(<InSarWorkbench api={api} />);
  assert.ok(english.getByRole("heading", { name: "InSAR Cloud" }));
  assert.ok(english.getByText("Scenes"));
  english.unmount();

  setCurrentLocale("ja");
  const japanese = render(<InSarWorkbench api={api} />);
  assert.ok(japanese.getByRole("heading", { name: "InSAR クラウド処理" }));
  assert.ok(japanese.getByText("影像選択"));
});

test("all five tropo modes send exact snake_case payloads, render warnings, and advance to results", async () => {
  const { api, prepareRequests, result } = createApi();
  const view = render(<InSarWorkbench api={api} searchScenes={[scene(reference), scene(secondary)]} />);
  addScenes(view);
  fireEvent.change(view.getByLabelText("批次名称"), { target: { value: "batch-2024" } });
  fireEvent.click(view.getByTestId("insar-step-4"));
  fireEvent.change(view.getByLabelText("MintPy 工作区目录"), { target: { value: "/workspace/mintpy_batch" } });

  const modes = [
    ["pyaps", "PyAPS · ERA5"],
    ["opera", "OPERA"],
    ["gacos", "GACOS"],
    ["height_correlation", "高程相关经验法"],
    ["no", "关闭大气校正"],
  ] as const;
  for (const [index, [method, label]] of modes.entries()) {
    fireEvent.click(view.getByTestId("insar-tropo-method"));
    fireEvent.click(view.getByRole("option", { name: label }));
    fireEvent.click(view.getByRole("button", { name: "生成 MintPy 工作区" }));
    await waitFor(() => assert.equal(prepareRequests.length, index + 1));
    const request = prepareRequests[prepareRequests.length - 1];
    assert.equal(request.tropo_method, method);
    assert.equal(request.unwrap_error_method, "no");
    assert.equal(request.use_gacos, method === "gacos");
    assert.equal(request.batch_name, "batch-2024");
    assert.equal(request.workspace_dir, "/workspace/mintpy_batch");
    assert.equal(request.coherence_threshold, 0.4);
  }

  fireEvent.click(view.getByTestId("insar-unwrap-method"));
  fireEvent.click(view.getByRole("option", { name: "桥接 + 相位闭合" }));
  assert.ok(view.getByText(/bridging 需要完整 conncomp 掩膜/));
  fireEvent.click(view.getByRole("button", { name: "生成 MintPy 工作区" }));
  await waitFor(() => assert.equal(prepareRequests.length, modes.length + 1));
  assert.equal(prepareRequests[prepareRequests.length - 1].unwrap_error_method, "bridging_phase_closure");

  assert.ok(view.getByText("backend warning: water mask absent"));
  fireEvent.click(view.getByRole("button", { name: /前往第 5 步查看结果/ }));
  assert.ok(view.getByRole("heading", { name: "结果与脚本" }));
  assert.ok(view.getByText(result.workspace_dir));
  assert.ok(view.getByText("smallbaselineApp.cfg"));
  assert.ok(view.getByText("run_mintpy.ps1"));
  assert.ok(view.getByText(/在外部运行生成的脚本后/));
});
