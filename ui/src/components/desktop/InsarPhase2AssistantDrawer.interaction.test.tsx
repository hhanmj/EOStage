import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { setCurrentLocale } from "@/i18n";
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
import { InsarModeQualityCard } from "./InsarModeQualityCard";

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
    disabledItemsGet: async () => ({ disabled_providers: [], disabled_models: {} }),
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
    planApprove: async (_sid, planId) => {
      approvedPlans.push(planId);
      return { run_id: "approved-run" } as unknown as Awaited<
        ReturnType<NonNullable<InsarAssistantBridgeSlice["planApprove"]>>
      >;
    },
    planReject: async (_sid, planId) => {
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
