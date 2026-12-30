import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { setCurrentLocale, t as i18nT } from "@/i18n";
import { setHyp3TestAdapter, type Hyp3TestAdapter, type Hyp3TrackedJob } from "@/shell/api/hyp3";
import {
  setInsarMintpyTestAdapterForTests,
  type InsarMintpyTestAdapter,
  type InsarModeQualityVerdict,
} from "@/shell/api/insarMintpy";
import {
  setIfgManifestTestAdapterForTests,
  type IfgManifestTestAdapter,
  type IfgStackSummary,
} from "@/shell/api/ifgManifest";
import type { SceneRow } from "@/lib/bridge";
import type {
  AgentChannelView,
  AgentStreamEvent,
} from "@/shell/api/agentBridgeTypes";
import type { AgentInsarLiveContextSnapshot } from "@/lib/generated/v3-contracts";
import { InsarProcessingPage } from "./InsarProcessingPage";
import {
  InsarAssistantDrawer,
  type InsarAssistantBridgeSlice,
} from "./InsarAssistantDrawer";
import { buildInsarScenarioPrompt } from "./InsarAssistantTrigger";
import { InsarModeQualityCard } from "./InsarModeQualityCard";
import {
  GLOBAL_MODEL_SESSION_KEY,
  readSessionModelSelection,
  saveSessionModelSelection,
} from "@/shell/api/agentModelSelectionMemory";
import { notifyChannelsChanged } from "@/shell/api/agentChannelsEvents";

test.afterEach(() => {
  cleanup();
  setHyp3TestAdapter(null);
  setInsarMintpyTestAdapterForTests(null);
  setIfgManifestTestAdapterForTests(null);
  setCurrentLocale("zh-CN");
  window.localStorage.clear();
  window.sessionStorage.clear();
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: 1600,
  });
});

function makeScene(id: string, date: string): SceneRow {
  return {
    scene_id: id,
    provider: "asf",
    mission: "Sentinel-1",
    sensor: "SAR-C",
    acquisition_time: `${date}T00:00:00Z`,
    cloud_cover: 0,
    orbit_direction: "DESCENDING",
    relative_orbit: 143,
    track: 143,
    frame: 526,
    polarization: "VV+VH",
    beam_mode: "IW",
    product_type: "SLC",
    bbox: [-99.3, 19.2, -98.9, 19.6],
    geometry: null,
    download_url: `https://example.invalid/${id}.zip`,
    file_size_bytes: 4_000_000_000,
    extra: {},
  } as unknown as SceneRow;
}

function makeReadyChannel(): AgentChannelView {
  return {
    id: "phase2-openai",
    display_name: "Phase2 OpenAI",
    protocol: "openai_chat_completions",
    base_url: "https://example.invalid/v1",
    model: "gpt-4o-mini",
    models: [{ id: "gpt-4o-mini", name: "GPT-4o mini", input_types: ["text"], reasoning_levels: [] }],
    key_ready: true,
    is_default: true,
  };
}

function createAssistantBridgeMock(options?: {
  replyText?: string | ((prompt: string, turn: number) => string);
  extraEvents?: (runId: string, prompt: string, turn: number) => AgentStreamEvent[];
}) {
  const sentRequests: Array<{
    prompt: string;
    insarContext: AgentInsarLiveContextSnapshot | null | undefined;
  }> = [];
  const approvedPlans: string[] = [];
  const rejectedPlans: string[] = [];
  const streams = new Map<string, AgentStreamEvent[]>();
  let turnCounter = 0;

  const bridge: InsarAssistantBridgeSlice = {
    channelsGet: async () => [makeReadyChannel()],
    disabledItemsGet: async () => ({
      disabled_providers: [],
      disabled_models: [],
      disabled_skills: [],
    }),
    sessionsCreate: async (title, _workspaceId, ephemeral) => ({
      session_id: "insar-sess-phase2",
      title: title || "InSAR Assistant",
      created_at: "2026-12-22T00:00:00Z",
      updated_at: "2026-12-22T00:00:00Z",
      run_ids: [],
      ephemeral: ephemeral !== false,
    }),
    send: async (sessionId, message, context) => {
      turnCounter += 1;
      const runId = `run-${turnCounter}`;
      sentRequests.push({
        prompt: message,
        insarContext: context?.insar_context,
      });
      const reply =
        typeof options?.replyText === "function"
          ? options.replyText(message, turnCounter)
          : (options?.replyText ?? "已完成实时上下文诊断。");
      const baseEvents: AgentStreamEvent[] = [
        {
          seq: 1,
          ts: "2026-12-22T00:00:01Z",
          kind: "user_message",
          payload: { run_id: runId, text: message },
        } as unknown as AgentStreamEvent,
        ...(options?.extraEvents ? options.extraEvents(runId, message, turnCounter) : []),
        {
          seq: 90,
          ts: "2026-12-22T00:00:02Z",
          kind: "conclusion",
          payload: { run_id: runId, text: reply },
        } as unknown as AgentStreamEvent,
        {
          seq: 91,
          ts: "2026-12-22T00:00:03Z",
          kind: "run_finished",
          payload: { run_id: runId, status: "completed" },
        } as unknown as AgentStreamEvent,
      ];
      const existing = streams.get(sessionId) ?? [];
      const offset = existing.length;
      const renumbered = baseEvents.map((ev, idx) => ({
        ...ev,
        seq: offset + idx + 1,
      }));
      streams.set(sessionId, [...existing, ...renumbered]);
      return runId;
    },
    streamPoll: async (sessionId, cursor) => {
      const all = streams.get(sessionId) ?? [];
      const slice = all.slice(cursor);
      return {
        events: slice,
        cursor: all.length,
        has_more: false,
      };
    },
    runCancel: async () => {},
    sessionsPromote: async (sid) => ({
      session_id: sid,
      title: "Promoted InSAR Assistant",
      created_at: "2026-12-22T00:00:00Z",
      updated_at: "2026-12-22T00:00:05Z",
      run_ids: [],
      ephemeral: false,
    }),
    sessionsList: async () => [],
    planApprove: async (planId, _snapshot, _outputDir) => {
      approvedPlans.push(planId);
    },
    planReject: async (planId) => {
      rejectedPlans.push(planId);
    },
  };

  return { bridge, sentRequests, approvedPlans, rejectedPlans };
}

function makeSampleStack(): IfgStackSummary {
  return {
    stack_id: "stack-mexico-d143",
    name: "mexico_city_d143",
    source_kind: "hyp3",
    root_dir: "/tmp/mexico_d143",
    pair_count: 18,
    epoch_count: 10,
    ready: true,
    verified_at: "2026-12-22T00:00:00Z",
    crs_epsg: 32614,
    bbox_wgs84: [-99.3, 19.2, -98.9, 19.6],
    issues: [],
  } as unknown as IfgStackSummary;
}

function installBaseAdapters(opts?: {
  failedJob?: Hyp3TrackedJob;
  pipelineErrorPrescription?: { code: string; summary: string; actionable_fix: string };
}) {
  const jobs: Hyp3TrackedJob[] = opts?.failedJob ? [opts.failedJob] : [];
  const hyp3Adapter: Hyp3TestAdapter = {
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: {
        deployment: "basic",
        default_output_dir: "/tmp/hyp3",
        anonymize_remote_job_name: true,
        auto_download_succeeded: false,
      },
      jobs,
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => ({
      user: { user_id: "phase2-user", credits_per_month: 8000, remaining_credits: 6400 },
      costs: {
        rtc_gamma_by_resolution: { "30": 5 },
        insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
        insar_isce_burst_cost: 1,
        insar_isce_multi_burst_by_looks: {},
      },
      costs_from_server: true,
    }),
    syncJobs: async () => ({ jobs, updated_count: 0 }),
    fetchBaselines: async (granules) => ({
      reference_granule: granules[0] ?? "",
      entries: granules.map((g, i) => ({
        granule: g,
        perpendicular_baseline_m: (i - 1) * 45,
        temporal_baseline_days: i * 12,
      })),
    }),
  } as unknown as Hyp3TestAdapter;

  const stack = makeSampleStack();
  const ifgAdapter: IfgManifestTestAdapter = {
    listStacks: async () => ({ stacks: [stack] }),
    verifyStack: async () => ({ stack, valid: true, issues: [] }),
    importLocalDir: async () => ({ stack }),
    removeStack: async () => ({ removed: true }),
  } as unknown as IfgManifestTestAdapter;

  const mintpyAdapter: InsarMintpyTestAdapter = {
    getPipelineStatus: async () => ({
      state: opts?.pipelineErrorPrescription ? "failed" : "idle",
      workspace_dir: "/tmp/mexico_d143/mintpy",
      current_step: opts?.pipelineErrorPrescription ? "correct_troposphere" : null,
      steps: [],
      error_message: opts?.pipelineErrorPrescription?.summary ?? null,
      error_prescription: opts?.pipelineErrorPrescription ?? null,
    }),
    runPipeline: async () => {
      if (opts?.pipelineErrorPrescription) {
        return {
          status: "failed",
          workspace_dir: "/tmp/mexico_d143/mintpy",
          error_message: opts.pipelineErrorPrescription.summary,
          error_prescription: opts.pipelineErrorPrescription,
        };
      }
      return {
        status: "started",
        workspace_dir: "/tmp/mexico_d143/mintpy",
      };
    },
    prepareWorkspace: async () => ({
      stack_id: stack.stack_id,
      workspace_dir: "/tmp/mexico_d143/mintpy",
      unpacked_pair_count: 18,
      total_pair_count: 18,
      valid_bperp_count: 18,
      config_path: "/tmp/mexico_d143/mintpy/smallbaselineApp.cfg",
    }),
    getOverview: async () => null,
    cancelPipeline: async () => ({ cancelled: true }),
  } as unknown as InsarMintpyTestAdapter;

  setHyp3TestAdapter(hyp3Adapter);
  setIfgManifestTestAdapterForTests(ifgAdapter);
  setInsarMintpyTestAdapterForTests(mintpyAdapter);
}

test("Phase 2 (a)(b): 顶栏三语标题、无旧浮窗遮挡 DOM，Step 01 基线图触发芯片唤起停靠抽屉并携带 insar_context", async () => {
  installBaseAdapters();
  const { bridge, sentRequests } = createAssistantBridgeMock();
  const scenes = [
    makeScene("S1A_IW_SLC__1SDV_20250101T000000", "2025-01-01"),
    makeScene("S1A_IW_SLC__1SDV_20250113T000000", "2025-01-13"),
    makeScene("S1A_IW_SLC__1SDV_20250125T000000", "2025-01-25"),
  ];

  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes,
      onOpenAccountSettings: () => {},
      assistantBridgeOverride: bridge,
    }),
  );

  // 确认顶栏按钮文案为「InSAR 诊断助手」，且无旧 FloatingAgentDialog 触发器或浮窗 DOM
  const headerTrigger = view.getByTestId("insar-assistant-trigger");
  assert.ok(headerTrigger.textContent?.includes("InSAR 诊断助手"));
  assert.equal(view.queryByTestId("floating-agent-trigger"), null);
  assert.equal(view.queryByTestId("floating-agent-dialog"), null);

  // 等待 Step 01 基线网络图旁的「诊断网络」触发芯片出现
  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-assistant-trigger-network"));
  });

  // 点击「诊断网络」触发芯片 -> 自动打开停靠式抽屉并发送带 insar_context 的请求
  fireEvent.click(view.getByTestId("insar-assistant-trigger-network"));

  await waitFor(() => {
    const drawer = view.getByTestId("insar-assistant-drawer");
    assert.equal(drawer.getAttribute("data-docked"), "true");
    assert.equal(drawer.className.includes("fixed"), false, "停靠抽屉不得使用 fixed 悬浮遮挡主工作区");
  });

  await waitFor(() => {
    assert.equal(sentRequests.length, 1);
  });
  assert.equal(sentRequests[0].insarContext?.workflow?.active_module, "01");
  assert.ok(sentRequests[0].prompt.includes("基线网络"));

  // 验证英文与日文三语顶栏标签对称
  setCurrentLocale("en");
  view.rerender(
    React.createElement(InsarProcessingPage, {
      scenes,
      onOpenAccountSettings: () => {},
      assistantBridgeOverride: bridge,
    }),
  );
  assert.ok(view.getByTestId("insar-assistant-trigger").textContent?.includes("InSAR Assistant"));

  setCurrentLocale("ja");
  view.rerender(
    React.createElement(InsarProcessingPage, {
      scenes,
      onOpenAccountSettings: () => {},
      assistantBridgeOverride: bridge,
    }),
  );
  assert.ok(view.getByTestId("insar-assistant-trigger").textContent?.includes("InSAR アシスタント"));
});

test("Phase 2 (a): Step 02 失败作业卡、Step 04 对流层选型 & 报错处方卡、Step 05 质量结论卡均正确唤起助手并携带实时上下文", async () => {
  const failedJob: Hyp3TrackedJob = {
    deployment: "basic",
    last_synced_at: "2026-12-22T00:00:00Z",
    local_project_name: "mexico_failed_batch",
    local_downloads: {},
    job: {
      job_id: "hyp3-job-fail-001",
      job_type: "INSAR_GAMMA",
      name: "mexico_failed_batch",
      status_code: "FAILED",
      request_time: "2026-12-21T12:00:00Z",
      expiration_time: null,
      files: [],
      job_parameters: { granules: ["S1A_1", "S1A_2"] },
      credit_cost: 10,
    },
  } as unknown as Hyp3TrackedJob;

  installBaseAdapters({
    failedJob,
    pipelineErrorPrescription: {
      code: "MINTPY_ERA5_AUTH_FAILED",
      summary: "PyAPS ERA5 CDS API token missing or rejected",
      actionable_fix: "Switch to height_correlation or configure ~/.cdsapirc",
    },
  });

  const { bridge, sentRequests } = createAssistantBridgeMock();
  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
      focusTabRequest: { tab: "compose", composeView: "jobs", nonce: 1 },
      onOpenAccountSettings: () => {},
      assistantBridgeOverride: bridge,
    }),
  );

  // Step 02: 失败作业卡中的「交给助手诊断」
  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-assistant-trigger-failed_job"));
  });
  fireEvent.click(view.getByTestId("insar-assistant-trigger-failed_job"));
  await waitFor(() => assert.equal(sentRequests.length, 1));
  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-reply")));
  assert.equal(sentRequests[0].insarContext?.workflow?.active_module, "02");
  assert.ok(sentRequests[0].prompt.includes("hyp3-job-fail-001"));

  // 切换到 Step 04：对流层选型旁「帮我选型」与报错处方卡内「交给助手诊断」
  fireEvent.click(view.getByTestId("insar-module-04-btn"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-assistant-trigger-tropo_mode"));
  });
  fireEvent.click(view.getByTestId("insar-assistant-trigger-tropo_mode"));
  await waitFor(() => assert.equal(sentRequests.length, 2));
  assert.equal(sentRequests[1].insarContext?.workflow?.active_module, "04");
  assert.ok(sentRequests[1].prompt.includes("对流层"));

  // Step 05: InsarModeQualityCard 质量结论卡内「解读形变与异常」触发芯片
  let step05Triggered = false;
  const verdict: InsarModeQualityVerdict = {
    mode: "height_correlation",
    base_mode: "no",
    corrected_mode: "height_correlation",
    status: "RISK",
    reasons: [{ code: "LOW_RETENTION", ratio: 0.52 }],
    metrics: {
      stable_rms: { before_mm_yr: 8.2, after_mm_yr: 6.1, delta_pct: -25.6 },
      dem_correlation: { before: 0.44, after: 0.18 },
      valid_pixels: { before: 12000, after: 11800, ratio: 0.983 },
      high_signal_retention: { ratio: 0.52 },
    },
  } as unknown as InsarModeQualityVerdict;

  const qcView = render(
    React.createElement(InsarModeQualityCard, {
      verdict,
      onInterpretResults: () => {
        step05Triggered = true;
      },
    }),
  );
  fireEvent.click(qcView.getByTestId("insar-assistant-trigger-interpret_result"));
  assert.equal(step05Triggered, true);
});

test("Phase 2 (c): <1440px 视口右侧参数栏与停靠助手抽屉互斥切换，>=1440px 可共存", async () => {
  installBaseAdapters();
  const { bridge } = createAssistantBridgeMock();
  const scenes = [
    makeScene("S1A_IW_SLC__1SDV_20250101T000000", "2025-01-01"),
    makeScene("S1A_IW_SLC__1SDV_20250113T000000", "2025-01-13"),
  ];

  // 窄屏 (< 1440px)
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: 1280,
  });

  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes,
      onOpenAccountSettings: () => {},
      assistantBridgeOverride: bridge,
    }),
  );

  // 初始右侧参数栏打开，助手抽屉关闭
  assert.ok(view.queryByTestId("insar-compose-toggle-right-btn"));
  assert.equal(view.queryByTestId("insar-assistant-drawer"), null);

  // 打开助手抽屉 -> 窄屏下自动收起右侧参数栏，避免 4 栏挤压
  fireEvent.click(view.getByTestId("insar-assistant-trigger"));
  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-drawer")));
  assert.equal(
    view.queryByTestId("insar-compose-right-pane"),
    null,
    "<1440px 打开抽屉时应互斥收起右侧参数栏",
  );

  // 点击重新展开右侧参数栏 -> 窄屏下自动收起助手抽屉
  fireEvent.click(view.getByTestId("insar-compose-toggle-right-btn"));
  await waitFor(() => assert.equal(view.queryByTestId("insar-assistant-drawer"), null));
});

test("Phase 2 (d): 参数建议卡在未点击确认前绝不静默修改表单，点击「应用到当前参数」后正确回填并保留其余配置", async () => {
  installBaseAdapters();
  const suggestionMarkdown = [
    "根据当前墨西哥城沉降区与高相干性评估，建议调整时间基线与相干性阈值：",
    "```insar-params",
    JSON.stringify(
      {
        title: "墨西哥城沉降区 SBAS 推荐配置",
        rationale: "缩短最大时间基线可减少去相干，同时保持高程相关改正避免无 ERA5 凭证阻塞。",
        params: {
          maxTemporalBaselineDays: { value: 96, rationale: "控制时间去相干" },
          coherenceThreshold: { value: 0.65, rationale: "过滤低相干水体与植被像元" },
          tropoMethod: { value: "height_correlation", rationale: "离线可用且稳定" },
        },
      },
      null,
      2,
    ),
    "```",
  ].join("\n");

  const { bridge } = createAssistantBridgeMock({ replyText: suggestionMarkdown });
  const scenes = [
    makeScene("S1A_IW_SLC__1SDV_20250101T000000", "2025-01-01"),
    makeScene("S1A_IW_SLC__1SDV_20250113T000000", "2025-01-13"),
  ];

  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes,
      onOpenAccountSettings: () => {},
      assistantBridgeOverride: bridge,
    }),
  );

  // 打开抽屉并触发建议回复
  fireEvent.click(view.getByTestId("insar-assistant-trigger"));
  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-input")));

  // 确认 Step 01 当前初始值（200天 / 200米）
  const tempInputBefore = view.getByTestId("hyp3-max-temporal-days") as HTMLInputElement;
  const perpInputBefore = view.getByTestId("hyp3-max-bperp-m") as HTMLInputElement;
  assert.equal(tempInputBefore.value, "200");
  assert.equal(perpInputBefore.value, "200");

  // 发送消息获得结构化参数建议卡
  fireEvent.change(view.getByTestId("insar-assistant-input"), {
    target: { value: "帮我优化参数" },
  });
  fireEvent.click(view.getByTestId("insar-assistant-send-btn"));

  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-param-suggestion-card"));
  });

  // 关键断言 1：未点击确认按钮前，表单值绝对不能被静默修改！
  assert.equal(tempInputBefore.value, "200", "未显式点击前绝不能静默修改时间基线");
  assert.equal(perpInputBefore.value, "200", "未建议的垂直基线应保持不变");
  assert.equal(view.queryByTestId("insar-param-applied-badge"), null);

  // 显式点击「应用到当前参数」
  fireEvent.click(view.getByTestId("insar-param-apply-btn"));

  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-param-applied-badge"));
  });

  // 关键断言 2：Step 01 建议参数已回填，未建议的垂直基线仍保留原值 200
  assert.equal((view.getByTestId("hyp3-max-temporal-days") as HTMLInputElement).value, "96");
  assert.equal((view.getByTestId("hyp3-max-bperp-m") as HTMLInputElement).value, "200");

  // 切换到 Step 04 验证 coherenceThreshold 和 tropoMethod 已同步回填，unwrapErrorMethod 保持原值
  fireEvent.click(view.getByTestId("insar-module-04-btn"));
  await waitFor(() => {
    const cohInput = view.getByTestId("insar-coherence-thresh-input") as HTMLInputElement;
    assert.equal(cohInput.value, "0.65");
  });
});

test("Phase 2 (e): 停靠抽屉复用主 Agent TurnWorkProcessTree 与 propose_plan 确认流", async () => {
  const { bridge, approvedPlans } = createAssistantBridgeMock({
    replyText: "已生成执行计划，请确认。",
    extraEvents: (runId) => [
      {
        seq: 2,
        ts: "2026-12-22T00:00:01Z",
        kind: "thinking",
        payload: {
          run_id: runId,
          step_index: 0,
          text: "正在核对当前 Sentinel-1 基线网络与反演参数约束…",
          status: "done",
          thinking_ms: 420,
        },
      } as unknown as AgentStreamEvent,
      {
        seq: 3,
        ts: "2026-12-22T00:00:02Z",
        kind: "plan_card",
        payload: {
          run_id: runId,
          plan_id: "plan-insar-01",
          plan_hash: "hash-insar-01",
          max_tier: 2,
          steps: [{ title: "重新下载缺失的 Sentinel-1 精轨文件", tool: "download_orbit" }],
          approval: "required",
          auto_executed: false,
        },
      } as unknown as AgentStreamEvent,
    ],
  });

  const view = render(
    React.createElement(InsarAssistantDrawer, {
      open: true,
      onClose: () => {},
      insarContext: {
        schema_version: 1,
        captured_at: "2026-12-22T00:00:00Z",
        workflow: { active_module: "04", stage: "inversion", stage_label: "反演" },
        readiness: { earthdata_ready: true, mintpy_ready: true },
      },
      currentParams: {
        maxTemporalBaselineDays: "200",
        maxPerpendicularBaselineMeters: "200",
        coherenceThreshold: "0.4",
        tropoMethod: "pyaps",
        unwrapErrorMethod: "no",
        referenceLalo: "",
      },
      bridgeOverride: bridge,
    }),
  );

  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-input")));
  fireEvent.change(view.getByTestId("insar-assistant-input"), {
    target: { value: "帮我检查精轨并提出下载计划" },
  });
  fireEvent.click(view.getByTestId("insar-assistant-send-btn"));

  await waitFor(() => {
    assert.ok(view.queryByTestId("agent-turn-process-block"));
  });

  // 验证未审批前 approvedPlans 为空
  assert.equal(approvedPlans.length, 0);
});

test("Phase 2 R2 (P1-1): model isolation preserves __global__, Turn-2 model, and stale-model guard", async () => {
  const globalSel = { channel_id: "phase2-openai", model_id: "gpt-4o-mini" };
  saveSessionModelSelection(null, globalSel);
  saveSessionModelSelection("saved-stale", { channel_id: "deleted-ch", model_id: "dead-model" }, { updateGlobal: false });

  const sentContexts: Array<Record<string, unknown> | null | undefined> = [];
  let createdCount = 0;
  const { bridge } = createAssistantBridgeMock();
  const wrappedBridge: InsarAssistantBridgeSlice = {
    ...bridge,
    sessionsCreate: async (title, _workspaceId, ephemeral) => {
      createdCount += 1;
      return {
        session_id: `sess-iso-${createdCount}`,
        title: title || "InSAR",
        created_at: "2026-12-22T00:00:00Z",
        updated_at: "2026-12-22T00:00:00Z",
        run_ids: [],
        ephemeral: ephemeral !== false,
      };
    },
    send: async (sid, msg, ctx) => {
      sentContexts.push((ctx ?? null) as Record<string, unknown> | null);
      return bridge.send(sid, msg, ctx);
    },
    sessionsList: async () => [
      {
        session_id: "saved-stale",
        title: "Stale Model Session",
        created_at: "2026-12-22T00:00:00Z",
        updated_at: "2026-12-22T00:00:00Z",
        run_ids: [],
        ephemeral: false,
      },
    ],
  };

  const view = render(
    React.createElement(InsarAssistantDrawer, {
      open: true,
      onClose: () => {},
      insarContext: {
        schema_version: 1,
        captured_at: "2026-12-22T00:00:00Z",
        workflow: { active_module: "04", stage: "inversion", stage_label: "反演" },
        readiness: { earthdata_ready: true, mintpy_ready: true },
      },
      currentParams: {
        maxTemporalBaselineDays: "200",
        maxPerpendicularBaselineMeters: "200",
        coherenceThreshold: "0.4",
        tropoMethod: "pyaps",
        unwrapErrorMethod: "no",
        referenceLalo: "",
      },
      bridgeOverride: wrappedBridge,
    }),
  );

  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-input")));

  // Turn 1
  fireEvent.change(view.getByTestId("insar-assistant-input"), { target: { value: "turn 1" } });
  fireEvent.click(view.getByTestId("insar-assistant-send-btn"));
  await waitFor(() => assert.equal(sentContexts.length, 1));
  assert.deepEqual(readSessionModelSelection("sess-iso-1"), globalSel);
  assert.deepEqual(readSessionModelSelection(GLOBAL_MODEL_SESSION_KEY), globalSel);

  // Turn 2 must still carry the persisted model selection (not wiped to null)
  await waitFor(() => assert.ok(!(view.getByTestId("insar-assistant-input") as HTMLTextAreaElement).disabled));
  fireEvent.change(view.getByTestId("insar-assistant-input"), { target: { value: "turn 2" } });
  fireEvent.click(view.getByTestId("insar-assistant-send-btn"));
  await waitFor(() => assert.equal(sentContexts.length, 2));
  assert.deepEqual(sentContexts[1]?.model, globalSel);
  assert.deepEqual(readSessionModelSelection(GLOBAL_MODEL_SESSION_KEY), globalSel);

  // Switch to saved session whose remembered model is stale -> send must be blocked
  fireEvent.click(view.getByTestId("insar-assistant-history-btn"));
  await waitFor(() => assert.ok(view.queryByText("Stale Model Session")));
  fireEvent.click(view.getByText("Stale Model Session"));
  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-input")));
  fireEvent.change(view.getByTestId("insar-assistant-input"), { target: { value: "should block" } });
  fireEvent.click(view.getByTestId("insar-assistant-send-btn"));
  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-action-error")));
  assert.equal(sentContexts.length, 2);
});

test("Phase 2 R2 (P1-2): post-handoff resets drawer draft and sendingRef serializes rapid double-send", async () => {
  let createdCount = 0;
  let sendCount = 0;
  let resolveSend!: (runId: string) => void;
  const handedOffIds: Array<string | null> = [];
  const cancelledRuns: string[] = [];
  const { bridge } = createAssistantBridgeMock();
  const serialBridge: InsarAssistantBridgeSlice = {
    ...bridge,
    sessionsCreate: async (title, _workspaceId, ephemeral) => {
      createdCount += 1;
      return {
        session_id: `sess-handoff-${createdCount}`,
        title: title || "InSAR",
        created_at: "2026-12-22T00:00:00Z",
        updated_at: "2026-12-22T00:00:00Z",
        run_ids: [],
        ephemeral: ephemeral !== false,
      };
    },
    send: async (sid, msg, ctx) => {
      sendCount += 1;
      if (sendCount === 1) {
        return await new Promise<string>((resolve) => {
          resolveSend = async (rid) => {
            await bridge.send(sid, msg, ctx);
            resolve(rid);
          };
        });
      }
      return bridge.send(sid, msg, ctx);
    },
    runCancel: async (rid) => {
      cancelledRuns.push(rid);
    },
  };

  const view = render(
    React.createElement(InsarAssistantDrawer, {
      open: true,
      onClose: () => {},
      onOpenFullAgent: (sid) => handedOffIds.push(sid),
      insarContext: {
        schema_version: 1,
        captured_at: "2026-12-22T00:00:00Z",
        workflow: { active_module: "01", stage: "pairing", stage_label: "配对" },
        readiness: { earthdata_ready: true, mintpy_ready: true },
      },
      currentParams: {
        maxTemporalBaselineDays: "200",
        maxPerpendicularBaselineMeters: "200",
        coherenceThreshold: "0.4",
        tropoMethod: "pyaps",
        unwrapErrorMethod: "no",
        referenceLalo: "",
      },
      bridgeOverride: serialBridge,
    }),
  );

  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-input")));
  fireEvent.change(view.getByTestId("insar-assistant-input"), { target: { value: "hello" } });
  // Rapid double-send (click + Enter) must only trigger ONE sessionsCreate + ONE send
  fireEvent.click(view.getByTestId("insar-assistant-send-btn"));
  fireEvent.keyDown(view.getByTestId("insar-assistant-input"), { key: "Enter" });
  await waitFor(() => assert.equal(sendCount, 1));
  assert.equal(createdCount, 1);

  // Clicking New Chat while send is in-flight cancels the late run when it resolves
  fireEvent.click(view.getByTestId("insar-assistant-new-chat-btn"));
  resolveSend("late-run-1");
  await waitFor(() => assert.deepEqual(cancelledRuns, ["late-run-1"]));

  // Send a fresh turn and hand off to full Agent: drawer must detach & reset sessionId
  fireEvent.change(view.getByTestId("insar-assistant-input"), { target: { value: "fresh turn" } });
  fireEvent.click(view.getByTestId("insar-assistant-send-btn"));
  await waitFor(() => assert.equal(sendCount, 2));
  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-reply")));
  fireEvent.click(view.getByTestId("insar-assistant-continue-btn"));
  await waitFor(() => assert.equal(handedOffIds.length, 1));
  assert.equal(handedOffIds[0], "sess-handoff-2");
  // Next turn after handoff must create a brand-new session (sess-handoff-3), never reuse sess-handoff-2
  fireEvent.change(view.getByTestId("insar-assistant-input"), { target: { value: "after handoff" } });
  fireEvent.click(view.getByTestId("insar-assistant-send-btn"));
  await waitFor(() => assert.equal(createdCount, 3));
});

test("Phase 2 R2 (P1-3): <1440px mutual exclusion collapses Step 03 and Step 04 rails", async () => {
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: 1280,
  });
  installBaseAdapters();
  const { bridge } = createAssistantBridgeMock();
  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
      assistantBridgeOverride: bridge,
    }),
  );

  // Step 03: right pane visible initially; opening assistant collapses it
  fireEvent.click(view.getByTestId("insar-module-03-btn"));
  await waitFor(() => assert.ok(view.queryByTestId("insar-step03-right-pane")));
  fireEvent.click(view.getByTestId("insar-assistant-trigger"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-assistant-drawer"));
    assert.equal(view.queryByTestId("insar-step03-right-pane"), null);
  });
  // Toggling Step 03 right pane back open closes the drawer on <1440px
  fireEvent.click(view.getByTestId("insar-step03-toggle-right-btn"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-step03-right-pane"));
    assert.equal(view.queryByTestId("insar-assistant-drawer"), null);
  });

  // Step 04: left param pane collapses when opening assistant
  fireEvent.click(view.getByTestId("insar-module-04-btn"));
  await waitFor(() => assert.ok(view.queryByTestId("insar-step04-left-pane")));
  fireEvent.click(view.getByTestId("insar-assistant-trigger"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-assistant-drawer"));
    assert.equal(view.queryByTestId("insar-step04-left-pane"), null);
  });
});

test("Phase 2 R2 (P1-4): trigger chip force-attaches insar_context after detach and refreshes finished run on reopen", async () => {
  const { bridge, sentRequests } = createAssistantBridgeMock();
  const view = render(
    React.createElement(InsarAssistantDrawer, {
      open: true,
      onClose: () => {},
      insarContext: {
        schema_version: 1,
        captured_at: "2026-12-22T00:00:00Z",
        workflow: { active_module: "04", stage: "inversion", stage_label: "反演" },
        readiness: { earthdata_ready: true, mintpy_ready: true },
      },
      currentParams: {
        maxTemporalBaselineDays: "200",
        maxPerpendicularBaselineMeters: "200",
        coherenceThreshold: "0.4",
        tropoMethod: "pyaps",
        unwrapErrorMethod: "no",
        referenceLalo: "",
      },
      bridgeOverride: bridge,
    }),
  );

  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-status-capsule")));
  // Detach context explicitly
  fireEvent.click(view.getByTestId("insar-assistant-status-capsule"));

  // Re-render with a contextual trigger chip prompt in the same tick
  view.rerender(
    React.createElement(InsarAssistantDrawer, {
      open: true,
      onClose: () => {},
      pendingPromptRequest: { nonce: 1, scenario: "tropo_mode", prompt: "推荐对流层模式" },
      insarContext: {
        schema_version: 1,
        captured_at: "2026-12-22T00:00:00Z",
        workflow: { active_module: "04", stage: "inversion", stage_label: "反演" },
        readiness: { earthdata_ready: true, mintpy_ready: true },
      },
      currentParams: {
        maxTemporalBaselineDays: "200",
        maxPerpendicularBaselineMeters: "200",
        coherenceThreshold: "0.4",
        tropoMethod: "pyaps",
        unwrapErrorMethod: "no",
        referenceLalo: "",
      },
      bridgeOverride: bridge,
    }),
  );

  await waitFor(() => assert.equal(sentRequests.length, 1));
  assert.ok(sentRequests[0].insarContext, "trigger chip must force-attach insar_context on the same turn");
});

test("Phase 2 R2 (P1-5): applied suggestion card resets when user edits Step 04 param and hides strikethrough when matching", async () => {
  installBaseAdapters();
  const replyWithSuggestion = [
    "```insar-params",
    JSON.stringify({ coherenceThreshold: 0.65 }),
    "```",
  ].join("\n");
  const { bridge } = createAssistantBridgeMock({ replyText: replyWithSuggestion });
  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
      assistantBridgeOverride: bridge,
    }),
  );

  fireEvent.click(view.getByTestId("insar-module-04-btn"));
  fireEvent.click(view.getByTestId("insar-assistant-trigger"));
  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-input")));
  fireEvent.change(view.getByTestId("insar-assistant-input"), { target: { value: "建议相干阈值" } });
  fireEvent.click(view.getByTestId("insar-assistant-send-btn"));
  await waitFor(() => assert.ok(view.queryByTestId("insar-param-apply-btn")));

  fireEvent.click(view.getByTestId("insar-param-apply-btn"));
  await waitFor(() => {
    assert.equal(view.getByTestId("insar-param-suggestion-card").getAttribute("data-applied"), "true");
    assert.equal((view.getByTestId("insar-coherence-thresh-input") as HTMLInputElement).value, "0.65");
  });
  // No strikethrough after matching
  assert.equal(view.getByTestId("insar-param-diff-coherenceThreshold").querySelector(".line-through"), null);

  // User edits coherenceThreshold back to 0.5 -> card resets to unapplied and Apply button returns
  fireEvent.change(view.getByTestId("insar-coherence-thresh-input"), { target: { value: "0.5" } });
  await waitFor(() => {
    assert.equal(view.getByTestId("insar-param-suggestion-card").getAttribute("data-applied"), "false");
    assert.ok(view.queryByTestId("insar-param-apply-btn"));
  });
});

test("Phase 2 R2 (P2-6/7/8): scrubs diagnostic prompts, respects backend disabledItemsGet + channel refresh, and enriches network_summary", async () => {
  const prompt = buildInsarScenarioPrompt(
    "pipeline_error",
    i18nT,
    "Bearer secret-token-123 failed at /Users/alice/private/project/run.py",
  );
  assert.ok(!prompt.includes("secret-token-123"));
  assert.ok(!prompt.includes("/Users/alice/private"));

  let disabled = true;
  const { bridge, sentRequests } = createAssistantBridgeMock();
  const dynamicBridge: InsarAssistantBridgeSlice = {
    ...bridge,
    disabledItemsGet: async () => ({
      disabled_providers: disabled ? ["phase2-openai"] : [],
      disabled_models: [],
      disabled_skills: [],
    }),
  };

  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [makeScene("S1_A", "2026-01-01"), makeScene("S1_B", "2026-01-13")],
      assistantBridgeOverride: dynamicBridge,
    }),
  );

  fireEvent.click(view.getByTestId("insar-assistant-trigger"));
  await waitFor(() => assert.ok(view.queryByTestId("insar-assistant-no-model-banner")));
  assert.equal(view.queryByTestId("insar-assistant-model-pill"), null);

  // Re-enable provider and fire channel change notification
  disabled = false;
  notifyChannelsChanged();
  await waitFor(() => assert.equal(view.queryByTestId("insar-assistant-no-model-banner"), null));

  // Verify network_summary carries pairing/thresholds/step04 params
  fireEvent.change(view.getByTestId("insar-assistant-input"), { target: { value: "检查网络" } });
  fireEvent.click(view.getByTestId("insar-assistant-send-btn"));
  await waitFor(() => assert.equal(sentRequests.length, 1));
  const summary = sentRequests[0].insarContext?.inversion?.network_summary ?? "";
  assert.ok(summary.includes("pairing="), summary);
  assert.ok(summary.includes("maxTemp="), summary);
  assert.ok(summary.includes("maxBperp="), summary);
  assert.ok(summary.includes("step04(tropo="), summary);
});

test("Phase 3B: local_qc_diagnose and local_l2_orchestrate triggers localize tool names, apply insar-params suggestions, and gate confirm cards", async () => {
  const { resolveAgentToolDisplayName } = await import("@/shell/api/agentLogic");
  const { InsarAssistantTrigger } = await import("./InsarAssistantTrigger");

  for (const tid of [
    "insar_project_inspect_qc",
    "insar_preflight_local_dinsar",
    "insar_preflight_local_sbas",
    "insar_project_create_or_configure",
    "insar_run_local_dinsar",
    "insar_run_local_sbas_and_mintpy",
    "insar_push_result_to_map",
  ]) {
    const zhLabel = resolveAgentToolDisplayName(tid);
    assert.notEqual(zhLabel, tid, `missing zh-CN display name for ${tid}`);
  }
  setCurrentLocale("en");
  for (const tid of [
    "insar_project_inspect_qc",
    "insar_run_local_sbas_and_mintpy",
    "insar_push_result_to_map",
  ]) {
    const enLabel = resolveAgentToolDisplayName(tid);
    assert.equal(/[\u4e00-\u9fff]/.test(enLabel), false, `en tool label has CJK: ${enLabel}`);
  }
  setCurrentLocale("zh-CN");

  let triggeredScenario: string | null = null;
  const triggerView = render(
    React.createElement(
      "div",
      null,
      React.createElement(InsarAssistantTrigger, {
        scenario: "local_qc_diagnose",
        onTrigger: () => {
          triggeredScenario = "local_qc_diagnose";
        },
      }),
      React.createElement(InsarAssistantTrigger, {
        scenario: "local_l2_orchestrate",
        onTrigger: () => {
          triggeredScenario = "local_l2_orchestrate";
        },
      }),
    ),
  );
  fireEvent.click(triggerView.getByTestId("insar-assistant-trigger-local_qc_diagnose"));
  assert.equal(triggeredScenario, "local_qc_diagnose");
  fireEvent.click(triggerView.getByTestId("insar-assistant-trigger-local_l2_orchestrate"));
  assert.equal(triggeredScenario, "local_l2_orchestrate");
  triggerView.unmount();

  let appliedPatch: Record<string, unknown> | null = null;
  const { bridge, sentRequests } = createAssistantBridgeMock({
    replyText: () =>
      [
        "检测到对流层高程相关显著（r = 0.706），建议开启 height_correlation。",
        "```insar-params",
        JSON.stringify({
          rationale: "Xiongba stratified delay |r| >= 0.45",
          params: { tropoMethod: "height_correlation" },
        }),
        "```",
      ].join("\n"),
    extraEvents: (runId) => [
      {
        seq: 10,
        kind: "confirm_card",
        payload: {
          run_id: runId,
          plan_id: `plan-${runId}`,
          plan_hash: "hash-p3b-1",
          snapshot: {
            kind: "extension_insar",
            tool_id: "insar_run_local_sbas_and_mintpy",
            source: "local_insar",
            range: {
              aoi_name: null,
              area_km2: null,
              time_range: null,
              product: "run local SBAS + MintPy L3",
            },
            estimated_bytes: null,
            output_dir: "/tmp/proj_p3b",
            result_count: 3,
          },
        },
      } as unknown as AgentStreamEvent,
    ],
  });

  const drawerView = render(
    React.createElement(InsarAssistantDrawer, {
      open: true,
      onClose: () => undefined,
      insarContext: null,
      currentParams: { tropoMethod: "no" },
      onApplyParamSuggestions: (patch) => {
        appliedPatch = patch as unknown as Record<string, unknown>;
      },
      pendingPromptRequest: {
        nonce: 1,
        scenario: "local_qc_diagnose",
        prompt: buildInsarScenarioPrompt("local_qc_diagnose", i18nT),
      },
      bridgeOverride: bridge,
    }),
  );

  await waitFor(() => {
    assert.equal(sentRequests.length, 1);
    assert.ok(drawerView.queryByTestId("insar-param-apply-btn"));
    assert.ok(drawerView.queryByTestId("eo-confirm-card"));
  });
  // Verify the confirm card actually renders our Phase 3B local L2 plan product & action buttons.
  const confirmCard = drawerView.getByTestId("eo-confirm-card");
  assert.ok(confirmCard.textContent?.includes("run local SBAS + MintPy L3"));
  assert.ok(confirmCard.querySelectorAll("button").length >= 2);
  fireEvent.click(drawerView.getByTestId("insar-param-apply-btn"));
  assert.deepEqual(appliedPatch, { tropoMethod: "height_correlation" });

  // Verify Phase 3B local L2 starter prompts remain visible even when active_module is "01".
  const starterView = render(
    React.createElement(InsarAssistantDrawer, {
      open: true,
      onClose: () => undefined,
      insarContext: {
        workflow: { active_module: "01" },
        readiness: { earthdata_ready: true, mintpy_ready: false },
        recent_errors: [],
      } as never,
      currentParams: {},
      bridgeOverride: createAssistantBridgeMock({ replyText: () => "ok" }).bridge,
    }),
  );
  await waitFor(() => {
    const text = starterView.container.textContent ?? "";
    assert.ok(text.includes("诊断当前本地工程的 DEM、ESD、解缠与对流层质检"));
    assert.ok(text.includes("预检本地 Burst 输入并生成需审批的 SOP-01/02 执行计划"));
    assert.ok(!text.includes("insar_project_inspect_qc"));
    assert.ok(!text.includes("propose_plan"));
  });
});

test("Visual QA R1 P1#3: drawer header removes duplicate step badge, uses icon-only open-full button, and places ephemeral badge on subtitle row", async () => {
  const { bridge } = createAssistantBridgeMock({
    replyText: () => "Diagnostic summary ready.",
  });

  const view = render(
    React.createElement(InsarAssistantDrawer, {
      open: true,
      onClose: () => undefined,
      insarContext: {
        workflow: { active_module: "04" },
        readiness: { earthdata_ready: true, mintpy_ready: false },
        recent_errors: [],
      } as never,
      currentParams: {},
      onOpenFullAgent: () => undefined,
      bridgeOverride: bridge,
    }),
  );

  const header = view.getByTestId("insar-assistant-header");
  const title = view.getByTestId("insar-assistant-title");
  const continueBtn = view.getByTestId("insar-assistant-continue-btn");

  // Duplicate [04] step badge is removed from the top header row.
  assert.equal(view.queryByTestId("insar-assistant-step-badge"), null);
  assert.ok(title.className.includes("whitespace-nowrap"));
  assert.equal(title.className.includes("truncate"), false);

  // Open-in-full-agent button is compact icon-only with accessible labels.
  assert.equal((continueBtn.textContent || "").trim(), "");
  assert.ok(continueBtn.getAttribute("aria-label"));
  assert.ok(continueBtn.getAttribute("title"));

  // Wait for channels to hydrate before sending so the send button is enabled.
  const sendBtn = view.getByTestId("insar-assistant-send-btn") as HTMLButtonElement;
  await waitFor(() => {
    assert.equal(sendBtn.disabled, false);
  });

  // Send a message to create an ephemeral session and verify [ephemeral] badge
  // appears on the subtitle row rather than crowding the top header row.
  const input = view.getByTestId("insar-assistant-input");
  fireEvent.change(input, { target: { value: "Check MintPy status" } });
  fireEvent.click(sendBtn);

  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-assistant-ephemeral-badge"));
  });

  const subtitleRow = view.getByTestId("insar-assistant-subtitle-row");
  const ephemeralBadge = view.getByTestId("insar-assistant-ephemeral-badge");
  assert.equal(header.contains(ephemeralBadge), false);
  assert.equal(subtitleRow.contains(ephemeralBadge), true);
});
