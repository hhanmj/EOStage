/**
 * Regression tests for Item 240 Slice 1 (Bugs #1, #2, #3, #4, #5).
 */
import "../../test-utils/setup-dom";
import test from "node:test";
import assert from "node:assert/strict";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, render } from "../../test-utils/render-harness";
import { I18nProvider } from "@/i18n";
import { DesktopTitlebar } from "./DesktopTitlebar";
import { AgentPlanCard } from "./AgentPlanCard";
import { AgentConfirmCard } from "./AgentConfirmCard";
import { UnifiedTurnProcessHeader } from "./agent/AgentThinkingCard";
import { computeUnifiedBaseLayerId } from "../../lib/spatial/unifiedMapLibreRenderer";
import { WorkbenchMap } from "../WorkbenchMap";
import { createMapLibreRuntime } from "../../test-utils/mapLibreRuntime";
import {
  AOI_BOUNDARY_SSOT,
  AOI_BBOX_FALLBACK_STYLE,
  normalizeBoundaryResolveTarget,
} from "@/lib/spatial/aoiStyle";
import {
  approveOutputDirArg,
  projectOutputDirRow,
  validateLocalOutputDir,
} from "@/shell/api/confirmCardOutputDir";
import {
  classifyPlanKind,
  extractLocalFileExportMeta,
  isLocalFileExportSnapshot,
} from "@/shell/api/agentConversationLogic";
import { agent as zhAgent } from "@/i18n/locales/zh-CN/agent";
import { agent as enAgent } from "@/i18n/locales/en/agent";
import { agent as jaAgent } from "@/i18n/locales/ja/agent";
import type { StreamConfirmCardItem, StreamPlanCardItem } from "@/shell/api/agentStreamLogic";
import type { ApplicationTask } from "@/shell/api/types";

test.afterEach(() => {
  cleanup();
});

test("Bug #1: DesktopTitlebar never shows active badge count greater than downloadTasks length", () => {
  const emptyView = render(
    <I18nProvider>
      <DesktopTitlebar
        activeDownloadCount={1}
        downloadTasks={[]}
        onOpenDownloadDrawer={() => {}}
      />
    </I18nProvider>
  );
  const trigger = emptyView.getByTestId("titlebar-download-trigger");
  assert.ok(
    trigger.textContent?.includes("0"),
    `Expected badge 0 when downloadTasks is empty, got: ${trigger.textContent}`
  );
  assert.ok(
    !trigger.getAttribute("title")?.includes("1 项进行中"),
    `Expected idle tooltip when downloadTasks is empty, got: ${trigger.getAttribute("title")}`
  );
  emptyView.unmount();

  const oneTask: ApplicationTask = {
    task_id: "task-1",
    revision: 1,
    status: "running",
    item_count: 1,
    completed_count: 0,
    failed_count: 0,
    done_bytes: 0,
    total_bytes: 1024,
  } as unknown as ApplicationTask;
  const clampedView = render(
    <I18nProvider>
      <DesktopTitlebar
        activeDownloadCount={5}
        downloadTasks={[oneTask]}
        onOpenDownloadDrawer={() => {}}
      />
    </I18nProvider>
  );
  assert.ok(
    clampedView.getByTestId("titlebar-download-trigger").textContent?.includes("1"),
    "Expected active badge clamped to downloadTasks active count"
  );
  clampedView.unmount();

  const completedTask: ApplicationTask = {
    ...oneTask,
    task_id: "task-done",
    status: "completed",
  } as unknown as ApplicationTask;
  const completedOnlyView = render(
    <I18nProvider>
      <DesktopTitlebar
        activeDownloadCount={1}
        downloadTasks={[completedTask]}
        onOpenDownloadDrawer={() => {}}
      />
    </I18nProvider>
  );
  const doneTrigger = completedOnlyView.getByTestId("titlebar-download-trigger");
  assert.ok(
    !doneTrigger.getAttribute("title")?.includes("1 项进行中"),
    `Expected idle tooltip when all tasks are completed, got: ${doneTrigger.getAttribute("title")}`
  );
});

test("Bug #2: normalizeBoundaryResolveTarget strips both datav: and nominatim: prefixes", () => {
  assert.deepEqual(normalizeBoundaryResolveTarget("datav:540600", "datav"), {
    provider: "datav",
    providerObjectId: "540600",
  });
  assert.deepEqual(normalizeBoundaryResolveTarget("datav:540600"), {
    provider: "datav",
    providerObjectId: "540600",
  });
  assert.deepEqual(normalizeBoundaryResolveTarget("540600"), {
    provider: "datav",
    providerObjectId: "540600",
  });
  assert.deepEqual(normalizeBoundaryResolveTarget("nominatim:relation:12345", "nominatim"), {
    provider: "nominatim",
    providerObjectId: "relation:12345",
  });
  assert.deepEqual(normalizeBoundaryResolveTarget("way:98765"), {
    provider: "nominatim",
    providerObjectId: "way:98765",
  });
  assert.deepEqual(normalizeBoundaryResolveTarget("node:54321"), {
    provider: "nominatim",
    providerObjectId: "node:54321",
  });
  assert.deepEqual(
    normalizeBoundaryResolveTarget("datav:540600", "datav", "540600"),
    { provider: "datav", providerObjectId: "540600" }
  );
  assert.equal(normalizeBoundaryResolveTarget("datav:"), null);
  assert.equal(normalizeBoundaryResolveTarget(""), null);
});

test("Bug #3: post-question continuation header suppresses 0s/+0.0s flash and dead step-count keys", () => {
  const now = Date.now();
  const view = render(
    <I18nProvider>
      <UnifiedTurnProcessHeader
        turnKey="turn-1-seg-1"
        isActive={true}
        isContinuation={true}
        isExpanded={false}
        onToggle={() => {}}
        startedAtMs={now}
        durationMs={0}
        toolStepCount={1}
        runningToolHint={null}
      />
    </I18nProvider>
  );
  const text = view.getByTestId("agent-turn-elapsed-header").textContent ?? "";
  assert.equal(text, "继续工作…");
  assert.ok(!text.includes("0.0"), `Unexpected 0.0 flash: ${text}`);
  assert.ok(!text.includes("+"), `Unexpected + prefix: ${text}`);
  assert.ok(!text.includes("个步骤"), `Unexpected step count: ${text}`);

  for (const [name, dict] of [
    ["zh-CN", zhAgent],
    ["en", enAgent],
    ["ja", jaAgent],
  ] as const) {
    assert.ok(
      !dict.thinking.continuingLiveDuration.includes("+"),
      `${name}: continuingLiveDuration must not contain '+'`
    );
    assert.ok(
      !("workedDurationWithSteps" in dict.thinking),
      `${name}: dead workedDurationWithSteps key must be removed`
    );
    assert.ok(
      !("continuedDurationWithSteps" in dict.thinking),
      `${name}: dead continuedDurationWithSteps key must be removed`
    );
  }
});

test("Bug #4: AOI_BOUNDARY_SSOT locks pure white outline + deep charcoal casing, removes purple duplicate, and toggles dashArray cleanly", async () => {
  assert.equal(AOI_BOUNDARY_SSOT.fillOpacity, 0);
  assert.equal(AOI_BOUNDARY_SSOT.casingColor, "#0f172a");
  assert.equal(AOI_BOUNDARY_SSOT.casingWidth, 5);
  assert.equal(AOI_BOUNDARY_SSOT.outlineColor, "#ffffff");
  assert.equal(AOI_BOUNDARY_SSOT.outlineWidth, 2.5);
  assert.equal(AOI_BOUNDARY_SSOT.lineCap, "round");
  assert.equal(AOI_BOUNDARY_SSOT.lineJoin, "round");
  assert.ok(Array.isArray(AOI_BBOX_FALLBACK_STYLE.dashArray));

  const globe = createMapLibreRuntime();
  const previewPolygon = {
    type: "Polygon",
    coordinates: [
      [
        [114.1, 30.4],
        [114.6, 30.4],
        [114.6, 30.8],
        [114.1, 30.8],
        [114.1, 30.4],
      ],
    ],
  };

  const makeMap = (fallback: boolean) => (
    <I18nProvider>
      <WorkbenchMap
        declutter
        chrome="panel"
        strictWorkspaceAoi
        bbox={null}
        aoiBbox={null}
        aoiGeometry={null}
        adminPreviewGeometry={previewPolygon}
        adminPreviewIsBboxFallback={fallback}
        scenes={[]}
        selectedSceneId={null}
        onSceneSelect={() => {}}
        drawMode="rect"
        drawActive={false}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        layerKey="cartoLight"
        tiandituToken=""
        onLayerChange={() => {}}
        globeRuntimeLoader={async () => globe.runtime}
      />
    </I18nProvider>
  );

  // Start with dashed fallback preview, then switch to solid resolved polygon
  const view = render(makeMap(true));
  const fallbackLegend = view.getByTestId("map-dock-legend");
  assert.ok(fallbackLegend.textContent?.includes("边界外包框预览（在线轮廓暂不可用）"));

  const adminBase = computeUnifiedBaseLayerId("transient:admin-boundary-preview");
  await waitFor(() => {
    assert.ok(globe.layers.has(`${adminBase}-line`));
  });
  assert.equal(
    globe.layers.has("globe-external-vector:admin-boundary-preview"),
    false,
    "admin-boundary-preview must NOT be duplicated into purple externalVectors"
  );
  assert.ok(
    Array.isArray(
      globe.layers.get(`${adminBase}-line`)?.paint?.["line-dasharray"]
    ),
    "fallback bbox line must carry line-dasharray"
  );

  view.rerender(makeMap(false));
  const resolvedLegend = view.getByTestId("map-dock-legend");
  assert.ok(resolvedLegend.textContent?.includes("AOI 真实边界"));
  await waitFor(() => {
    const lineLayer = globe.layers.get(`${adminBase}-line`);
    assert.ok(lineLayer);
    assert.equal(lineLayer.paint?.["line-color"], "#ffffff");
    assert.equal(lineLayer.paint?.["line-dasharray"], undefined);
  });
  assert.equal(
    globe.layers.has("globe-external-vector:admin-boundary-preview"),
    false,
    "resolved admin-boundary-preview must NOT carry purple externalVectors layer"
  );
  const fillOpacity =
    globe.state.paints.get(`${adminBase}-fill:fill-opacity`) ??
    globe.layers.get(`${adminBase}-fill`)?.paint?.["fill-opacity"];
  assert.equal(fillOpacity, 0, "resolved preview interior must stay hollow");
  const casingLayer = globe.layers.get(`${adminBase}-casing`);
  assert.equal(casingLayer?.paint?.["line-color"], "#0f172a");
  assert.equal(casingLayer?.paint?.["line-width"], 5);
});

test("Bug #5: local file export plans and confirm cards never masquerade as download queue", () => {
  assert.equal(classifyPlanKind([{ tool_id: "write_local_document" }]), "export");
  assert.equal(
    classifyPlanKind([
      { tool_id: "search_start" },
      { tool_id: "export_local_table" },
    ]),
    "mixed"
  );
  assert.equal(classifyPlanKind([{ tool_id: "search_start" }]), "retrieval");

  const planItem: StreamPlanCardItem = {
    kind: "plan_card",
    seq: 1,
    run_id: "run-1",
    plan_id: "plan-1",
    auto_executed: false,
    steps: [
      {
        tool_id: "write_local_document",
        label_zh: "导出 issue 报告为 Markdown 文件",
        status: "pending",
      },
    ],
  };
  const planView = render(
    <I18nProvider>
      <AgentPlanCard item={planItem} />
    </I18nProvider>
  );
  const planTitleEl = planView.getByText("本地文件导出计划");
  assert.ok(planTitleEl);
  assert.equal(
    planTitleEl.parentElement?.className.includes("items-center"),
    true,
    "Plan title should be grouped with its status icon in a left flex cluster"
  );
  assert.equal(planView.queryByText("遥感检索与执行计划"), null);
  planView.unmount();

  const legacySnapshot = {
    source: "local_files",
    range: {
      aoi_name: null,
      area_km2: null,
      time_range: null,
      product: "issue-report.md (md)",
    },
    estimated_bytes: null,
    output_dir: "/tmp/exports",
    result_count: null,
    already_queued_count: null,
    orbit_directions: [],
    selected_items_preview: [],
  };
  assert.equal(isLocalFileExportSnapshot(legacySnapshot), true);
  assert.deepEqual(extractLocalFileExportMeta(legacySnapshot), {
    exportKind: null,
    filename: "issue-report.md",
    format: "md",
    hasGeometry: false,
  });

  // P1-2: local export output_dir editing works end-to-end on both POSIX and Windows
  const localRow = projectOutputDirRow(legacySnapshot, null);
  assert.equal(localRow.editable, true);
  assert.equal(localRow.approveBlocked, false);
  assert.equal(validateLocalOutputDir("/Users/demo/exports"), null);
  assert.equal(validateLocalOutputDir("D:\\EOStage\\Exports"), null);
  assert.equal(approveOutputDirArg(legacySnapshot, "/Users/demo/exports"), "/Users/demo/exports");
  assert.equal(approveOutputDirArg(legacySnapshot, "D:\\EOStage\\Exports"), "D:\\EOStage\\Exports");

  const confirmItem: StreamConfirmCardItem = {
    kind: "confirm_card",
    seq: 2,
    run_id: "run-1",
    plan_id: "plan-1",
    auto_executed: false,
    snapshot: legacySnapshot as unknown as StreamConfirmCardItem["snapshot"],
  };
  const confirmView = render(
    <I18nProvider>
      <AgentConfirmCard
        item={{
          ...confirmItem,
          approval: {
            decision: "manual",
            mode: "confirm_changes",
            card_reasons: ["tool_requires_confirm"],
          },
        }}
        sourceLabel="未知"
        onApprove={() => {}}
        onReject={() => {}}
        onViewOnMap={() => {}}
      />
    </I18nProvider>
  );
  assert.ok(confirmView.getByText("确认导出本地文件"));
  assert.ok(confirmView.getByText("issue-report.md"));
  const fmtBadge = confirmView.getByText("md");
  assert.ok(
    fmtBadge.className.includes("border") && fmtBadge.className.includes("dark:border-white/15"),
    `Expected crisp dark-mode border on format badge, got: ${fmtBadge.className}`
  );
  assert.ok(confirmView.getByText("确认导出"));
  // Visual QA P1 #1: tautology fallback reason box must NOT render
  assert.equal(confirmView.queryByText("需要你确认的原因："), null);
  assert.equal(confirmView.queryByText("该操作需要确认"), null);
  // Visual QA P2 #3: [更改…] button sits on the same horizontal row as the directory text
  const changeBtn = confirmView.getByText("更改…");
  const pathSpan = confirmView.getByTitle("/tmp/exports");
  assert.ok(
    changeBtn.parentElement?.parentElement === pathSpan.parentElement?.parentElement,
    "Expected [更改…] button and directory path to share the same inline row container"
  );
  assert.equal(confirmView.queryByText("确认加入下载队列"), null);
  assert.equal(confirmView.queryByText("加入下载队列"), null);
  assert.equal(confirmView.queryByText("在地图上查看"), null);
  assert.equal(confirmView.queryByText("未知"), null);
  assert.equal(confirmView.queryByText("加入后可在下载中心暂停或取消。"), null);
  confirmView.unmount();

  // Specific non-generic reason still renders cleanly when provided
  const specificReasonView = render(
    <I18nProvider>
      <AgentConfirmCard
        item={{
          ...confirmItem,
          approval: {
            decision: "manual",
            mode: "confirm_changes",
            card_reasons: ["size_unknown"],
          },
        }}
        onApprove={() => {}}
        onReject={() => {}}
      />
    </I18nProvider>
  );
  assert.ok(specificReasonView.getByText("需要你确认的原因："));
  specificReasonView.unmount();

  // P2-3: export_spatial_vector shows map button ONLY when snapshot carries geometry
  const vecNoGeom = {
    ...legacySnapshot,
    export_kind: "export_spatial_vector",
    has_geometry: false,
  };
  const vecNoGeomView = render(
    <I18nProvider>
      <AgentConfirmCard
        item={{ ...confirmItem, snapshot: vecNoGeom as unknown as StreamConfirmCardItem["snapshot"] }}
        onViewOnMap={() => {}}
      />
    </I18nProvider>
  );
  assert.equal(vecNoGeomView.queryByText("在地图上查看"), null);
  vecNoGeomView.unmount();

  const vecWithGeom = {
    ...legacySnapshot,
    export_kind: "export_spatial_vector",
    has_geometry: true,
  };
  const vecWithGeomView = render(
    <I18nProvider>
      <AgentConfirmCard
        item={{ ...confirmItem, snapshot: vecWithGeom as unknown as StreamConfirmCardItem["snapshot"] }}
        onViewOnMap={() => {}}
      />
    </I18nProvider>
  );
  assert.ok(vecWithGeomView.getByText("在地图上查看"));
});
