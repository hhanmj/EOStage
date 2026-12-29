import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { act } from "react";
import { render, cleanup, fireEvent } from "../../../test-utils/render-harness";
import {
  AgentMarkdownRenderer,
  splitInlineThink,
  cleanCopyableMarkdown,
  serializeMarkdownTable,
  serializeTableCsv,
} from "./AgentMarkdownRenderer";
import { AgentThinkingCard } from "./AgentThinkingCard";
import { AgentMessageActionBar } from "./AgentMessageActionBar";
import { AgentRevertConfirmDialog } from "./AgentRevertConfirmDialog";
import {
  AgentQuestionCard,
  isPassiveDismissQuestionOption,
} from "./AgentQuestionCard";
import type { AgentQuestionAnswer } from "@/lib/generated/v3-contracts";
import { AgentMapSceneDrawer } from "./AgentMapSceneDrawer";
import { AgentConclusionCard } from "../AgentConclusionCard";
import { AgentToolGroupCard } from "../AgentToolGroupCard";
import { AgentErrorCard } from "../AgentErrorCard";
import type {
  StreamConclusionItem,
  StreamErrorItem,
  StreamToolGroupItem,
} from "../../../shell/api/agentStreamLogic";

test.afterEach(() => {
  cleanup();
});

test("Agent 2.0 Slice C 组件与交互测试套件", async (suite) => {
  await suite.test(
    "1. AgentMarkdownRenderer 渲染标题/加粗/斜体/行内代码/列表/引用/GFM 表格/代码复制，且绝不泄露 <think>",
    async () => {
      const md = [
        "<think>内部推理步骤：不应出现在正文 DOM</think>",
        "### 合肥市 Sentinel-1 检索摘要",
        "",
        "已定位 **安徽省合肥市**（*InSAR 干涉像对*），工具 `working_aoi_set` 与景号 `S1A_IW_SLC__1SDV_20251001` 下划线保持原样。",
        "",
        "> 建议使用同轨同极化 SLC 数据做干涉配准。",
        "",
        "- 升轨 Track 142（VV+VH）",
        "- 降轨 Track 47（VV+VH）",
        "",
        "| 景号 | 轨道 | 云量 |",
        "| :--- | :---: | ---: |",
        "| S1A_001 | 升轨 | 0.0% |",
        "| LC09_002 | 降轨 | 4.5% |",
        "",
        "```json",
        '{"adcode": "340100", "city": "合肥市"}',
        "```",
      ].join("\n");

      const view = render(<AgentMarkdownRenderer content={md} />);
      const root = view.getByTestId("agent-markdown-renderer");
      assert.ok(root.classList.contains("select-text"), "正文容器必须允许文本选取");
      assert.ok(
        !(root.textContent || "").includes("内部推理步骤"),
        "<think> 内容绝不能渲染在正文中"
      );
      assert.ok(!(root.textContent || "").includes("<think>"));

      // 标题、加粗、斜体、下划线免疫
      assert.ok(view.getByText("合肥市 Sentinel-1 检索摘要"));
      assert.strictEqual(view.getByText("安徽省合肥市").tagName, "STRONG");
      assert.strictEqual(view.getByText("InSAR 干涉像对").tagName, "EM");
      assert.ok((root.textContent || "").includes("S1A_IW_SLC__1SDV_20251001"));

      // GFM 表格
      const tableWrap = view.getByTestId("agent-markdown-table");
      assert.strictEqual(tableWrap.querySelectorAll("th").length, 3);
      assert.strictEqual(tableWrap.querySelectorAll("tbody tr").length, 2);

      // 围栏代码块与复制反馈
      const codeBlock = view.getByTestId("agent-code-block");
      assert.ok((codeBlock.textContent || "").includes("json"));
      const copyBtn = view.getByTestId("btn-copy-code-block");
      assert.ok((copyBtn.textContent || "").includes("复制代码"));
      await act(async () => {
        fireEvent.click(copyBtn);
      });
      assert.ok((copyBtn.textContent || "").includes("已复制"));

      cleanup();

      // 未闭合 <think> 尾部也不得渲染
      const unclosedView = render(<AgentMarkdownRenderer content="<think>尚未闭合的思考流..." />);
      assert.strictEqual(unclosedView.queryByTestId("agent-markdown-renderer"), null);
      assert.strictEqual(splitInlineThink("<think>流式思考").answerMarkdown, "");
    }
  );

  await suite.test(
    "2. AgentThinkingCard 空思考非思考态严格返回 null；思考中实时读秒，完成后自动折叠并支持点击展开/收起",
    async () => {
      // 2.1 非思考且空内容 -> 严格返回 null（绝不渲染「已思考 0.0 秒」）
      const emptyDone = render(<AgentThinkingCard status="done" thinkingText="" />);
      assert.strictEqual(emptyDone.queryByTestId("agent-thinking-card"), null);
      assert.strictEqual(emptyDone.container.textContent, "");
      cleanup();

      const wsIdle = render(<AgentThinkingCard status="idle" thinkingText="   " />);
      assert.strictEqual(wsIdle.queryByTestId("agent-thinking-card"), null);
      cleanup();

      // 2.2 思考中 -> 显示「思考中 · X.X 秒」，转换为 done 后自动收起为「已思考 X.X 秒」
      const startedAt = Date.now() - 1600;
      const view = render(
        <AgentThinkingCard
          status="thinking"
          thinkingText="第一步：匹配合肥行政区代码 340100"
          startedAtMs={startedAt}
        />
      );

      const toggle = view.getByTestId("agent-thinking-toggle");
      assert.match(toggle.textContent || "", /思考中 · \d+\.\d 秒/);
      const liveBody = view.getByTestId("agent-thinking-body");
      assert.ok(liveBody.classList.contains("select-text"));
      assert.ok((liveBody.textContent || "").includes("340100"));

      // 切换为 done -> 自动收起
      view.rerender(
        <AgentThinkingCard
          status="done"
          thinkingText="第一步：匹配合肥行政区代码 340100"
          startedAtMs={startedAt}
          durationMs={2340}
        />
      );

      const collapsedToggle = view.getByTestId("agent-thinking-toggle");
      assert.ok((collapsedToggle.textContent || "").includes("已思考 2.3 秒"));
      assert.strictEqual(view.queryByTestId("agent-thinking-body"), null);

      // 点击展开 -> 再次显示可复制推理内容
      fireEvent.click(collapsedToggle);
      assert.ok(view.getByTestId("agent-thinking-body"));

      // 再次点击收起
      fireEvent.click(collapsedToggle);
      assert.strictEqual(view.queryByTestId("agent-thinking-body"), null);
    }
  );

  await suite.test(
    "3. AgentMessageActionBar 用户轮（复制/重新编辑并重发/回撤）与助手轮（纯净复制剔除 <think>/重试/停止）",
    async () => {
      const copiedPayloads: string[] = [];
      const editedCalls: Array<{ text: string; turnIndex?: number }> = [];
      const revertedTurns: Array<number | undefined> = [];

      const userView = render(
        <AgentMessageActionBar
          role="user"
          content="查询合肥最近一个月的 Sentinel-1 影像"
          turnIndex={2}
          onCopy={(txt) => copiedPayloads.push(txt)}
          onEditResend={(newText, idx) => {
            editedCalls.push({ text: newText, turnIndex: idx });
          }}
          onRevertTurn={(idx) => {
            revertedTurns.push(idx);
          }}
        />
      );

      assert.ok(userView.getByTestId("agent-user-turn-actions"));
      await act(async () => {
        fireEvent.click(userView.getByTestId("btn-copy-user-msg"));
      });
      assert.deepStrictEqual(copiedPayloads, ["查询合肥最近一个月的 Sentinel-1 影像"]);

      // 打开内联编辑框 -> 修改并确认重发
      fireEvent.click(userView.getByTestId("btn-edit-resend-msg"));
      const textarea = userView.getByTestId("agent-edit-textarea") as HTMLTextAreaElement;
      assert.strictEqual(textarea.value, "查询合肥最近一个月的 Sentinel-1 影像");
      fireEvent.change(textarea, {
        target: { value: "查询武汉最近三个月的 Sentinel-1 升轨影像" },
      });
      await act(async () => {
        fireEvent.click(userView.getByTestId("btn-confirm-edit-resend"));
      });
      assert.deepStrictEqual(editedCalls, [
        { text: "查询武汉最近三个月的 Sentinel-1 升轨影像", turnIndex: 2 },
      ]);

      // 回撤此轮
      fireEvent.click(userView.getByTestId("btn-revert-turn"));
      assert.deepStrictEqual(revertedTurns, [2]);

      // 统一「撤回并编辑」模式（未传 onEditResend）：运行中也允许点击，只渲染合并后的撤回并编辑按钮
      userView.rerender(
        <AgentMessageActionBar
          role="user"
          content="运行中提问"
          turnIndex={5}
          isRunning={true}
          onRevertTurn={(idx) => {
            revertedTurns.push(idx);
          }}
        />
      );
      assert.ok(userView.queryByTestId("btn-edit-resend-msg") === null);
      const unifiedRevertBtn = userView.getByTestId("btn-revert-turn") as HTMLButtonElement;
      assert.strictEqual(unifiedRevertBtn.disabled, false);
      assert.strictEqual(unifiedRevertBtn.getAttribute("aria-label"), "撤回并编辑");
      fireEvent.click(unifiedRevertBtn);
      assert.deepStrictEqual(revertedTurns, [2, 5]);

      cleanup();

      // 助手轮操作栏：复制时自动剔除 <think> 块，支持重试与停止切换
      const assistantCopied: string[] = [];
      const retriedRuns: string[] = [];
      const stoppedRuns: string[] = [];

      const asstView = render(
        <AgentMessageActionBar
          role="assistant"
          content={"<think>这是隐藏思考内容</think>\n\n已为您检索到 **6 景** 升轨数据。"}
          runId="run-88"
          turnIndex={3}
          isRunning={false}
          onCopy={(txt) => assistantCopied.push(txt)}
          onRetryTurn={(id) => {
            if (id) retriedRuns.push(id);
          }}
          onStopRun={(id) => {
            if (id) stoppedRuns.push(id);
          }}
        />
      );

      assert.ok(asstView.getByTestId("agent-assistant-turn-actions"));
      await act(async () => {
        fireEvent.click(asstView.getByTestId("btn-copy-assistant-msg"));
      });
      assert.deepStrictEqual(assistantCopied, ["已为您检索到 **6 景** 升轨数据。"]);
      assert.ok(!cleanCopyableMarkdown("<think>secret</think>公开结果").includes("secret"));

      fireEvent.click(asstView.getByTestId("btn-retry-turn"));
      assert.deepStrictEqual(retriedRuns, ["run-88"]);

      asstView.rerender(
        <AgentMessageActionBar
          role="assistant"
          content="正在生成..."
          runId="run-88"
          isRunning={true}
          onStopRun={(id) => {
            if (id) stoppedRuns.push(id);
          }}
        />
      );
      assert.strictEqual(asstView.queryByTestId("btn-retry-turn"), null);
      fireEvent.click(asstView.getByTestId("btn-stop-run"));
      assert.deepStrictEqual(stoppedRuns, ["run-88"]);
    }
  );

  await suite.test("4. AgentQuestionCard 澄清问题选项卡片点击回传", () => {
    const selected: string[] = [];
    const view = render(
      <AgentQuestionCard
        questionZh="检索到升降轨两套覆盖，请确认优先使用的轨道方向："
        options={[
          { label_zh: "升轨 (Track 142)", value: "ASCENDING", recommended: true },
          { label_zh: "降轨 (Track 47)", value: "DESCENDING" },
        ]}
        onSelectOption={(val) => selected.push(val)}
      />
    );

    assert.ok(view.getByTestId("agent-question-card"));
    assert.ok(view.getByText("推荐"));
    const opt0 = view.getByTestId("agent-question-option-0");
    assert.strictEqual(opt0.getAttribute("data-option-value"), "ASCENDING");
    fireEvent.click(opt0);
    assert.deepStrictEqual(selected, ["ASCENDING"]);
    assert.strictEqual(opt0.getAttribute("aria-pressed"), "true");
    cleanup();

    // Owner 2026-11-21: 选中「暂不下载，先保留检索结果」后，仅高亮真实选中项，不再把第 1 个推荐项标蓝
    assert.equal(isPassiveDismissQuestionOption("keep_only", "暂不下载，先保留检索结果"), true);
    assert.equal(isPassiveDismissQuestionOption("download_all", "下载全部 35 景"), false);
    const settledView = render(
      <AgentQuestionCard
        questionZh="按哪种方式提交局部裁剪任务？"
        selectedValue="keep_only"
        dismissed
        options={[
          { label_zh: "下载全部 35 景", value: "download_all", recommended: true },
          { label_zh: "暂不下载，先保留检索结果", value: "keep_only" },
        ]}
      />
    );
    // Settled card defaults to compact summary (unselected option pills collapsed)
    assert.ok(settledView.queryByTestId("agent-question-option-0") === null);
    assert.ok(settledView.getByTestId("agent-question-settled-badge"));
    assert.equal(settledView.queryByText("推荐"), null);
    fireEvent.click(settledView.getByTestId("agent-question-expand-details"));
    assert.equal(settledView.getByTestId("agent-question-option-0").getAttribute("aria-pressed"), "false");
    assert.equal(settledView.getByTestId("agent-question-option-1").getAttribute("aria-pressed"), "true");
    assert.equal(
      settledView.getByTestId("agent-question-option-0").className.includes("border-sp-accent"),
      false
    );
    assert.equal(settledView.queryByText("推荐"), null);
    cleanup();

    // 4.1 统一多题步进向导（一次只展示 1 题）+ 自动前进 + 自定义「其他 / 补充说明」结构化提交
    const submittedStructured: Array<{ answers: AgentQuestionAnswer[]; summary: string }> = [];
    const multiQView = render(
      <AgentQuestionCard
        questionId="q-multi-1"
        titleZh="检索前请确认筛选细节"
        questionZh="请确认极化与时间窗"
        questions={[
          {
            id: "orbit",
            header_zh: "轨道方向",
            question_zh: "优先保留哪个轨道？",
            multi_select: false,
            allow_custom: true,
            options: [
              { label_zh: "升轨", value: "ASCENDING", recommended: true },
              { label_zh: "降轨", value: "DESCENDING" },
            ],
          },
          {
            id: "window",
            header_zh: "时间范围",
            question_zh: "检索哪些时段？",
            multi_select: true,
            allow_custom: true,
            options: [
              { label_zh: "最近半年", value: "6m" },
              { label_zh: "最近一年", value: "1y" },
            ],
          },
        ]}
        options={[]}
        onSubmitAnswers={(ans, summary) => {
          submittedStructured.push({ answers: ans, summary });
        }}
      />
    );
    assert.ok(multiQView.getByTestId("agent-question-item-0"));
    assert.ok(multiQView.queryByTestId("agent-question-item-1") === null);
    assert.ok(multiQView.getByTestId("agent-question-step-indicator").textContent?.includes("1 / 2"));
    // Selecting single-select Q1 option auto-advances to Q2
    fireEvent.click(multiQView.getByTestId("agent-question-option-0"));
    assert.ok(multiQView.getByTestId("agent-question-item-1"));
    assert.ok(multiQView.queryByTestId("agent-question-item-0") === null);
    assert.ok(
      multiQView.getByTestId("agent-question-submit-btn").textContent?.includes("1/2")
    );
    fireEvent.click(multiQView.getByTestId("agent-question-1-option-0"));
    fireEvent.click(multiQView.getByTestId("agent-question-1-other-toggle"));
    const customInput = multiQView.getByTestId("agent-question-1-custom-input") as HTMLInputElement;
    fireEvent.change(customInput, { target: { value: "重点补充 2025 春季" } });
    fireEvent.click(multiQView.getByTestId("agent-question-submit-btn"));
    assert.strictEqual(submittedStructured.length, 1);
    assert.strictEqual(submittedStructured[0].answers.length, 2);
    assert.deepStrictEqual(submittedStructured[0].answers[0].values, ["ASCENDING"]);
    assert.deepStrictEqual(submittedStructured[0].answers[1].values, ["6m"]);
    assert.strictEqual(submittedStructured[0].answers[1].custom_text, "重点补充 2025 春季");
    cleanup();

    // 4.2 历史卡片 readOnly + status="answered" 默认紧凑摘要、展开后永久锁定
    let lockedClicks = 0;
    const lockedView = render(
      <AgentQuestionCard
        questionId="q-hist-1"
        questionZh="已回答过的历史问题"
        status="answered"
        readOnly={true}
        answerSummaryZh="升轨"
        answers={[{ question_id: "q1", values: ["ASCENDING"], labels_zh: ["升轨"] }]}
        options={[
          { label_zh: "升轨", value: "ASCENDING", recommended: true },
          { label_zh: "降轨", value: "DESCENDING" },
        ]}
        onSelectOption={() => {
          lockedClicks += 1;
        }}
      />
    );
    assert.ok(lockedView.getByTestId("agent-question-settled-badge"));
    assert.ok(lockedView.getByTestId("agent-question-answer-summary").textContent?.includes("升轨"));
    assert.ok(lockedView.queryByTestId("agent-question-option-0") === null);
    fireEvent.click(lockedView.getByTestId("agent-question-expand-details"));
    const lockedOpt0 = lockedView.getByTestId("agent-question-option-0") as HTMLButtonElement;
    assert.strictEqual(lockedOpt0.disabled, true);
    assert.strictEqual(lockedOpt0.getAttribute("aria-pressed"), "true");
    fireEvent.click(lockedOpt0);
    assert.strictEqual(lockedClicks, 0);
    cleanup();

    // 4.3 Typed description_zh renders cleanly as muted secondary line below concise label_zh
    const descView = render(
      <AgentQuestionCard
        questionId="q-desc-1"
        questionZh="请选择 SAR 产品级别："
        options={[
          {
            label_zh: "Sentinel-1 SLC",
            value: "SLC",
            recommended: true,
            description_zh: "保留复数相位，可用于 InSAR 形变干涉测量",
          },
          {
            label_zh: "Sentinel-1 GRD",
            value: "GRD",
            description_zh: "仅含幅度无相位，不可用于 InSAR，适合洪涝水体提取",
          },
        ]}
      />
    );
    assert.ok(descView.getByText("Sentinel-1 SLC"));
    assert.ok(descView.getByText("保留复数相位，可用于 InSAR 形变干涉测量"));
    assert.ok(descView.getByText("仅含幅度无相位，不可用于 InSAR，适合洪涝水体提取"));
    cleanup();

    // 4.4 Settled/answered expanded card also preserves option description_zh
    const settledDescView = render(
      <AgentQuestionCard
        questionId="q-desc-settled"
        questionZh="请选择 SAR 产品级别："
        status="answered"
        readOnly={true}
        answerSummaryZh="Sentinel-1 SLC"
        answers={[{ question_id: "q1", values: ["SLC"], labels_zh: ["Sentinel-1 SLC"] }]}
        options={[
          {
            label_zh: "Sentinel-1 SLC",
            value: "SLC",
            description_zh: "保留复数相位，可用于 InSAR 形变干涉测量",
          },
          {
            label_zh: "Sentinel-1 GRD",
            value: "GRD",
            description_zh: "仅含幅度无相位，不可用于 InSAR",
          },
        ]}
      />
    );
    fireEvent.click(settledDescView.getByTestId("agent-question-expand-details"));
    assert.ok(settledDescView.getByText("保留复数相位，可用于 InSAR 形变干涉测量"));
    assert.ok(settledDescView.getByText("仅含幅度无相位，不可用于 InSAR"));
    cleanup();
  });

  await suite.test("5. AgentMapSceneDrawer 分栏地图底部景详情抽屉交互", () => {
    const empty = render(<AgentMapSceneDrawer scene={null} />);
    assert.strictEqual(empty.queryByTestId("agent-map-scene-drawer"), null);
    cleanup();

    const events: string[] = [];
    const view = render(
      <AgentMapSceneDrawer
        scene={{
          scene_id: "S1A_IW_SLC__1SDV_20261015T101230_056112",
          platform: "Sentinel-1A",
          product_type: "SLC",
          beam_mode: "IW",
          polarization: "VV+VH",
          orbit_direction: "ASCENDING",
          relative_orbit: 142,
          acquisition_datetime: "2026-10-15T10:12:30Z",
          incidence_angle_deg: 38.4,
          file_size_remote: 4_294_967_296,
        }}
        isChecked={false}
        isQuicklookActive={false}
        onToggleQuicklook={(id, next) => events.push(`ql:${id}:${next}`)}
        onToggleCheckScene={(id) => events.push(`chk:${id}`)}
        onDownloadScene={(id) => events.push(`dl:${id}`)}
        onClose={() => events.push("close")}
      />
    );

    const drawer = view.getByTestId("agent-map-scene-drawer");
    assert.ok(drawer);
    assert.strictEqual(
      view.getByTestId("agent-scene-drawer-title").textContent,
      "S1A_IW_SLC__1SDV_20261015T101230_056112"
    );
    assert.strictEqual(view.getByTestId("agent-scene-drawer-orbit").textContent, "升轨");
    assert.strictEqual(view.getByTestId("agent-scene-drawer-polarization").textContent, "VV+VH");
    assert.ok((drawer.textContent || "").includes("入射角 38.4°"));
    assert.ok((drawer.textContent || "").includes("4.0 GB") || (drawer.textContent || "").includes("4 GB"));

    fireEvent.click(view.getByTestId("btn-drawer-toggle-quicklook"));
    fireEvent.click(view.getByTestId("btn-drawer-check-scene"));
    fireEvent.click(view.getByTestId("btn-drawer-download-scene"));
    fireEvent.click(view.getByTestId("btn-drawer-close"));

    assert.deepStrictEqual(events, [
      "ql:S1A_IW_SLC__1SDV_20261015T101230_056112:true",
      "chk:S1A_IW_SLC__1SDV_20261015T101230_056112",
      "dl:S1A_IW_SLC__1SDV_20261015T101230_056112",
      "close",
    ]);
  });

  await suite.test(
    "6. 升级卡片：AgentToolGroupCard（步骤徽章、折叠态胶囊 [data-tool-id]、定位地图、无多余眼睛按钮、详细模式可收起）与 AgentConclusionCard / AgentErrorCard",
    () => {
      const locatedTools: string[] = [];

      const toolGroup: StreamToolGroupItem = {
        kind: "tool_group",
        seq: 1,
        run_id: "run-9",
        status: "done",
        rounds: [
          {
            run_id: "run-9",
            call_id: "c-aoi",
            tool_id: "working_aoi_set",
            status: "done",
            summary_zh: "已绑定安徽省合肥市 (340100)",
            input_summary: "admin_code: 340100",
            output_summary: "已保存安徽省合肥市研究区",
          },
          {
            run_id: "run-9",
            call_id: "c-prog",
            tool_id: "search_progress",
            status: "done",
            result_count: 14,
            summary_zh: "Sentinel-1 检索完成",
          },
        ],
      };

      // 6.1 折叠态下，关键空间工具胶囊仍然暴露 [data-tool-id="working_aoi_set"] 与定位地图按钮，且不再渲染多余「眼睛」按钮
      const collapsedView = render(
        <AgentToolGroupCard
          item={toolGroup}
          isExpanded={false}
          stepDetailMode="detailed"
          onLocateOnMap={(r) => locatedTools.push(r.tool_id)}
        />
      );
      assert.ok(collapsedView.getByText("工具执行步骤"));
      assert.strictEqual(collapsedView.queryByText("详细思考链"), null);
      const aoiPill = collapsedView.container.querySelector('[data-tool-id="working_aoi_set"]');
      assert.ok(aoiPill, "折叠态下必须存在 [data-tool-id='working_aoi_set'] 胶囊");
      assert.strictEqual(aoiPill?.getAttribute("data-tool-status"), "done");

      fireEvent.click(collapsedView.getByTestId("btn-tool-locate-map"));
      assert.strictEqual(collapsedView.queryByTestId("btn-tool-view-map"), null);
      assert.deepStrictEqual(locatedTools, ["working_aoi_set"]);

      cleanup();

      // 6.1a 失败的 admin_boundary_search 或缺少有效 preview_bbox 的轮次绝不渲染「定位地图」按钮
      const boundaryEdgeGroup: StreamToolGroupItem = {
        kind: "tool_group",
        seq: 2,
        run_id: "run-9b",
        status: "done",
        rounds: [
          {
            run_id: "run-9b",
            call_id: "c-fail",
            tool_id: "admin_boundary_search",
            status: "failed",
            summary_zh: "检索失败",
            preview_bbox: [92.16, 27.56, 98.75, 30.67],
          },
          {
            run_id: "run-9b",
            call_id: "c-nobbox",
            tool_id: "admin_boundary_search",
            status: "done",
            result_count: 1,
            summary_zh: "无坐标",
          },
          {
            run_id: "run-9b",
            call_id: "c-empty",
            tool_id: "admin_boundary_search",
            status: "done",
            result_count: 0,
            preview_bbox: [92.16, 27.56, 98.75, 30.67],
            summary_zh: "0 个候选",
          },
          {
            run_id: "run-9b",
            call_id: "c-ok",
            tool_id: "admin_boundary_search",
            status: "done",
            result_count: 1,
            preview_bbox: [92.16, 27.56, 98.75, 30.67],
            summary_zh: "西藏自治区 / 林芝市",
          },
        ],
      };
      const locatedBoundary: string[] = [];
      const boundaryCollapsed = render(
        <AgentToolGroupCard
          item={boundaryEdgeGroup}
          isExpanded={false}
          onLocateOnMap={(r) => locatedBoundary.push(r.call_id)}
        />
      );
      assert.strictEqual(
        boundaryCollapsed.queryAllByTestId("btn-tool-locate-map").length,
        1,
        "折叠态仅成功的且带有效 preview_bbox 的 admin_boundary_search 才渲染定位地图按钮"
      );
      fireEvent.click(boundaryCollapsed.getByTestId("btn-tool-locate-map"));
      assert.deepStrictEqual(locatedBoundary, ["c-ok"]);
      cleanup();

      const boundaryExpanded = render(
        <AgentToolGroupCard
          item={boundaryEdgeGroup}
          isExpanded={true}
          onLocateOnMap={(r) => locatedBoundary.push(r.call_id)}
        />
      );
      assert.strictEqual(
        boundaryExpanded.queryAllByTestId("btn-tool-locate-map").length,
        1,
        "展开态仅成功的且带有效 preview_bbox 的 admin_boundary_search 才渲染定位地图按钮"
      );
      cleanup();

      // 6.1c P1-2: running / cancelled / interrupted 空间工具行与 clear:true 清空工作区行绝不渲染定位地图按钮
      const nonDoneSpatialGroup: StreamToolGroupItem = {
        kind: "tool_group",
        seq: 3,
        run_id: "run-9c",
        status: "running",
        rounds: [
          {
            run_id: "run-9c",
            call_id: "c-run",
            tool_id: "working_aoi_set",
            status: "running",
            summary_zh: "正在绑定工作区",
          },
          {
            run_id: "run-9c",
            call_id: "c-cancel",
            tool_id: "map_workspace_action",
            status: "cancelled",
            summary_zh: "已取消定位",
          },
          {
            run_id: "run-9c",
            call_id: "c-int",
            tool_id: "working_aoi_set",
            status: "interrupted",
            summary_zh: "连接中断",
          },
          {
            run_id: "run-9c",
            call_id: "c-clear",
            tool_id: "working_aoi_set",
            status: "done",
            input_summary: "clear: true",
            output_summary: "已清空工作区",
            summary_zh: "已清空工作区",
          },
        ],
      };
      const nonDoneCollapsed = render(
        <AgentToolGroupCard
          item={nonDoneSpatialGroup}
          isExpanded={false}
          onLocateOnMap={() => undefined}
        />
      );
      assert.strictEqual(
        nonDoneCollapsed.queryAllByTestId("btn-tool-locate-map").length,
        0,
        "折叠态 running/cancelled/interrupted/clear 空间工具行不得渲染定位地图按钮"
      );
      cleanup();

      const nonDoneExpanded = render(
        <AgentToolGroupCard
          item={nonDoneSpatialGroup}
          isExpanded={true}
          onLocateOnMap={() => undefined}
        />
      );
      assert.strictEqual(
        nonDoneExpanded.queryAllByTestId("btn-tool-locate-map").length,
        0,
        "展开态 running/cancelled/interrupted/clear 空间工具行不得渲染定位地图按钮"
      );
      cleanup();

      // 6.1b 详细模式下步骤详情默认展开，点击行可收起再点击可重新展开，且行尾无眼睛按钮
      const detailedView = render(
        <AgentToolGroupCard
          item={toolGroup}
          isExpanded={true}
          stepDetailMode="detailed"
        />
      );
      assert.strictEqual(detailedView.queryByTestId("btn-tool-view-map"), null);
      assert.strictEqual(detailedView.getAllByTestId("agent-tool-row-detail-drawer").length, 2);
      const triggers = detailedView.getAllByTestId("agent-tool-row-trigger");
      fireEvent.click(triggers[0]);
      assert.strictEqual(detailedView.getAllByTestId("agent-tool-row-detail-drawer").length, 1);
      fireEvent.click(triggers[0]);
      assert.strictEqual(detailedView.getAllByTestId("agent-tool-row-detail-drawer").length, 2);

      cleanup();

      // 6.2 AgentConclusionCard 整合思考折叠条 + Markdown 表格 + 纯净复制栏
      const concItem: StreamConclusionItem = {
        kind: "conclusion",
        seq: 5,
        run_id: "run-9",
        text: "<think>核验批次 b-1</think>\n### 检索结果\n- **14 景** Sentinel-1 SLC",
        claims: [],
        reasoning_off_refused: false,
        thinking_ms: 1500,
      };
      const concView = render(<AgentConclusionCard item={concItem} showActionBar />);
      assert.ok(concView.getByTestId("agent-thinking-toggle").textContent?.includes("已思考 1.5 秒"));
      assert.ok(concView.getByText("检索结果"));
      assert.strictEqual(concView.getByText("14 景").tagName, "STRONG");
      assert.ok(concView.getByTestId("agent-assistant-turn-actions"));

      cleanup();

      // 6.3 AgentErrorCard 支持一键重试且收起时不泄露 snake_case
      const retriedErrRuns: string[] = [];
      const errItem: StreamErrorItem = {
        kind: "error",
        seq: 6,
        run_id: "run-err-1",
        code: "model_timeout_error",
        status: "failed",
        plan_id: null,
      };
      const errView = render(
        <AgentErrorCard item={errItem} onRetry={(id) => retriedErrRuns.push(id)} />
      );
      assert.ok(!/[a-z]+_[a-z_]+/.test(errView.container.textContent || ""));
      fireEvent.click(errView.getByTestId("btn-error-retry"));
      assert.deepStrictEqual(retriedErrRuns, ["run-err-1"]);

      cleanup();
      let signInRequests = 0;
      const guestErrView = render(
        <AgentErrorCard
          item={{ ...errItem, code: "guest_rate_limited" }}
          onSignIn={() => {
            signInRequests += 1;
          }}
        />
      );
      assert.ok(guestErrView.getByTestId("btn-error-sign-in").textContent?.includes("登录"));
      fireEvent.click(guestErrView.getByTestId("btn-error-sign-in"));
      assert.equal(signInRequests, 1);
    }
  );

  await suite.test(
    "7. AgentMarkdownRenderer 零依赖科学公式渲染：支持块级 \\[...\\]/$$...$$ 矩阵、行内 \\(...\\)/$...$ 分式根号希腊字母，且不误伤 $100 金额与景号下划线",
    () => {
      const mathMd = [
        "入射角 \\(\\theta_i\\) 与波长 $\\lambda = 5.6\\text{ cm}$ 满足相位关系：预算 $100 至 $200 不受影响。",
        "",
        "\\[\\Delta \\phi \\approx \\frac{4\\pi}{\\lambda} \\cdot \\sqrt{x^2 + y^2} \\times \\cos(\\theta_i)\\]",
        "",
        "协方差矩阵如下：",
        "\\[",
        "\\begin{bmatrix}",
        "\\sigma_{1}^2 & \\rho \\\\",
        "\\rho & \\sigma_{2}^2",
        "\\end{bmatrix}",
        "\\]",
      ].join("\n");

      const view = render(<AgentMarkdownRenderer content={mathMd} />);
      const root = view.getByTestId("agent-markdown-renderer");
      const text = root.textContent || "";

      // 不得裸露原始 LaTeX 反斜杠控制词
      assert.ok(!text.includes("\\theta"), "不应裸露 \\theta 源码");
      assert.ok(!text.includes("\\frac"), "不应裸露 \\frac 源码");
      assert.ok(!text.includes("\\begin{bmatrix}"), "不应裸露 \\begin{bmatrix} 源码");
      assert.ok(!text.includes("\\["), "不应裸露 \\[ 定界符");
      assert.ok(!text.includes("\\("), "不应裸露 \\( 定界符");

      // 渲染出对应希腊字母、运算符与结构组件
      assert.ok(text.includes("θ"), "应渲染希腊字母 θ");
      assert.ok(text.includes("λ"), "应渲染希腊字母 λ");
      assert.ok(text.includes("Δ"), "应渲染希腊字母 Δ");
      assert.ok(text.includes("≈"), "应渲染约等于号 ≈");
      assert.ok(text.includes("×"), "应渲染乘号 ×");
      assert.ok(text.includes("√"), "应渲染根号 √");
      assert.ok(text.includes("$100 至 $200"), "金额 $100 至 $200 必须保持原样不被误判为公式");

      assert.ok(view.getByTestId("agent-math-frac"), "应渲染分式结构组件");
      assert.ok(view.getByTestId("agent-math-sqrt"), "应渲染根号结构组件");
      assert.ok(view.getByTestId("agent-math-matrix"), "应渲染矩阵结构组件");
      assert.strictEqual(view.getAllByTestId("agent-math-block").length, 2);
    }
  );

  await suite.test(
    "8. AgentMarkdownRenderer rich harness：表格复制 Markdown / 下载 CSV / 放大预览弹窗、代码块换行切换、公式复制 LaTeX",
    async () => {
      let copiedText = "";
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: {
          writeText: async (text: string) => {
            copiedText = text;
          },
        },
      });

      const richMd = [
        "| 参数 | 数值 |",
        "| :--- | ---: |",
        "| 波长, 波段 | 5.6 cm |",
        "| 阈值 | 250 |",
        "",
        "```python",
        "very_long_line_of_python_code = 'check_line_wrap_toggle_state'",
        "```",
        "",
        "$$\\Delta \\phi = \\frac{4\\pi}{\\lambda} d$$",
      ].join("\n");

      const view = render(<AgentMarkdownRenderer content={richMd} />);

      // 8.1 复制表格 Markdown
      await act(async () => {
        fireEvent.click(view.getByTestId("btn-copy-table-markdown"));
      });
      assert.ok(copiedText.includes("| 参数 | 数值 |"));
      assert.ok(copiedText.includes("| 波长, 波段 | 5.6 cm |"));

      // 8.2 CSV 序列化含 BOM 与引号转义
      const csv = serializeTableCsv(["参数", "数值"], [["波长, 波段", "5.6 cm"]]);
      assert.ok(csv.startsWith("\uFEFF"));
      assert.ok(csv.includes('"波长, 波段",5.6 cm'));
      assert.ok(serializeMarkdownTable(["A"], ["left"], [["1"]]).includes("| A |"));
      fireEvent.click(view.getByTestId("btn-download-table-csv"));

      // 8.3 放大预览表格弹窗（点击遮罩不可关闭，关闭按钮可关闭）
      fireEvent.click(view.getByTestId("btn-expand-table-preview"));
      const modalBackdrop = view.getByTestId("table-preview-modal");
      assert.ok(modalBackdrop);
      fireEvent.click(modalBackdrop);
      assert.ok(view.getByTestId("table-preview-modal"), "点击遮罩应阻止误关闭预览窗");
      fireEvent.click(view.getByTestId("btn-close-table-preview"));
      assert.strictEqual(view.queryByTestId("table-preview-modal"), null);

      // 8.4 代码块自动换行开关
      const codeBlock = view.getByTestId("agent-code-block");
      const pre = codeBlock.querySelector("pre")!;
      assert.ok(pre.className.includes("whitespace-pre"));
      assert.ok(!pre.className.includes("whitespace-pre-wrap"));
      fireEvent.click(view.getByTestId("btn-toggle-code-wrap"));
      assert.ok(pre.className.includes("whitespace-pre-wrap"));

      // 8.5 块级公式复制 LaTeX
      await act(async () => {
        fireEvent.click(view.getByTestId("btn-copy-math-latex"));
      });
      assert.strictEqual(copiedText, "\\Delta \\phi = \\frac{4\\pi}{\\lambda} d");
    }
  );

  await suite.test(
    "9. AgentRevertConfirmDialog 默认勾选工作区回退、运行中提示、取消勾选及取消关闭",
    async () => {
      const confirmCalls: boolean[] = [];
      let cancelCalls = 0;
      const view = render(
        <AgentRevertConfirmDialog
          open={true}
          isRunning={true}
          previewText="帮我检索阜阳市最近一年的 Sentinel-1 升轨数据"
          onCancel={() => {
            cancelCalls += 1;
          }}
          onConfirm={(restoreWorkspace) => {
            confirmCalls.push(restoreWorkspace);
          }}
        />
      );
      assert.ok(view.getByTestId("agent-revert-confirm-dialog"));
      assert.ok(view.getByText("确认撤销"));
      assert.ok(view.getByText("当前回复正在进行中，确认后将先停止生成。"));
      assert.equal(view.queryByText("帮我检索阜阳市最近一年的 Sentinel-1 升轨数据"), null);
      const checkbox = view.getByTestId(
        "agent-revert-restore-workspace-checkbox"
      ) as HTMLInputElement;
      assert.strictEqual(checkbox.checked, true);

      await act(async () => {
        fireEvent.click(view.getByTestId("btn-confirm-revert-action"));
      });
      assert.deepStrictEqual(confirmCalls, [true]);

      fireEvent.click(checkbox);
      assert.strictEqual(checkbox.checked, false);
      await act(async () => {
        fireEvent.click(view.getByTestId("btn-confirm-revert-action"));
      });
      assert.deepStrictEqual(confirmCalls, [true, false]);

      fireEvent.click(view.getByTestId("btn-cancel-revert-confirm"));
      assert.strictEqual(cancelCalls, 1);
    }
  );

  await suite.test(
    "10. AgentMarkdownRenderer 表格操作栏对齐：标题/短标题/单条编号标题与复制下载放大同排对齐，独立表格与长段落后表格使用紧凑集成顶栏",
    async () => {
      const md = [
        "### 1. 合肥市行政区边界（WGS84 坐标系范围及周边缓冲区详细说明用于长标题换行不挤压按钮）",
        "",
        "| 字段 | 值 |",
        "| :--- | :--- |",
        "| 行政区 | 合肥市 |",
        "",
        "**2. 平台数据源检索能力**",
        "",
        "| 数据源 | 状态 |",
        "| :--- | :--- |",
        "| Sentinel-1 | 可用 |",
        "",
        "1. 合肥市推荐像对",
        "",
        "| 轨道 | 方向 |",
        "| :--- | :--- |",
        "| 142 | 升轨 |",
        "",
        "这是一段包含完整句号的说明文字，用来解释下方表格中的各项参数含义以及筛选规则，因此不应被强行塞进表格操作栏。",
        "",
        "| 参数 | 默认值 |",
        "| :--- | ---: |",
        "| 云量上限 | 20% |",
        "| 分辨率 | 10 m |",
        "",
        "---",
        "",
        "| 独立列A | 独立列B |",
        "| :--- | :--- |",
        "| v1 | v2 |",
      ].join("\n");

      const view = render(<AgentMarkdownRenderer content={md} />);
      const tables = view.getAllByTestId("agent-markdown-table");
      assert.strictEqual(tables.length, 5);

      // 1) Heading + table paired on same header row, long heading wraps cleanly without squishing 3 buttons
      const t0HeaderRow = tables[0].querySelector('[data-testid="md-table-header-row"]');
      assert.ok(t0HeaderRow !== null);
      assert.ok(tables[0].querySelector('[data-testid="md-table-standalone-bar"]') === null);
      const t0Heading = t0HeaderRow!.querySelector("h4");
      assert.ok(t0Heading !== null);
      assert.ok((t0Heading!.textContent || "").includes("1. 合肥市行政区边界"));
      assert.ok(t0Heading!.className.includes("break-words"));
      assert.ok(t0HeaderRow!.querySelector('[data-testid="btn-copy-table-markdown"]') !== null);
      assert.ok(t0HeaderRow!.querySelector('[data-testid="btn-download-table-csv"]') !== null);
      assert.ok(t0HeaderRow!.querySelector('[data-testid="btn-expand-table-preview"]') !== null);
      const t0ActionsParent = t0HeaderRow!.querySelector('[data-testid="btn-copy-table-markdown"]')!.parentElement!.parentElement!;
      assert.ok(t0ActionsParent.className.includes("shrink-0"));

      // 2) Bold short title paragraph + table paired on same header row
      const t1HeaderRow = tables[1].querySelector('[data-testid="md-table-header-row"]');
      assert.ok(t1HeaderRow !== null);
      assert.ok(tables[1].querySelector('[data-testid="md-table-standalone-bar"]') === null);
      assert.ok((t1HeaderRow!.querySelector("strong")?.textContent || "").includes("2. 平台数据源检索能力"));
      assert.ok(t1HeaderRow!.querySelector('[data-testid="btn-expand-table-preview"]') !== null);

      // 3) Single-item ordered list title + table paired on same header row
      const t2HeaderRow = tables[2].querySelector('[data-testid="md-table-header-row"]');
      assert.ok(t2HeaderRow !== null);
      assert.ok(tables[2].querySelector('[data-testid="md-table-standalone-bar"]') === null);
      assert.ok((t2HeaderRow!.querySelector("ol li")?.textContent || "").includes("合肥市推荐像对"));
      assert.ok(t2HeaderRow!.querySelector('[data-testid="btn-download-table-csv"]') !== null);

      // 4) Table after full sentence paragraph uses compact integrated standalone bar (never swallows prose)
      assert.ok(tables[3].querySelector('[data-testid="md-table-header-row"]') === null);
      const t3Bar = tables[3].querySelector('[data-testid="md-table-standalone-bar"]');
      assert.ok(t3Bar !== null);
      assert.ok((t3Bar!.textContent || "").includes("2 行 × 2 列"));
      assert.ok(t3Bar!.querySelector('[data-testid="btn-copy-table-markdown"]') !== null);
      assert.ok(t3Bar!.querySelector('[data-testid="btn-download-table-csv"]') !== null);
      assert.ok(t3Bar!.querySelector('[data-testid="btn-expand-table-preview"]') !== null);
      assert.ok(view.getByText(/这是一段包含完整句号的说明文字/).tagName === "P");

      // 5) Standalone table after hr uses compact integrated standalone bar
      assert.ok(tables[4].querySelector('[data-testid="md-table-header-row"]') === null);
      const t4Bar = tables[4].querySelector('[data-testid="md-table-standalone-bar"]');
      assert.ok(t4Bar !== null);
      assert.ok((t4Bar!.textContent || "").includes("1 行 × 2 列"));
      assert.ok(tables[4].querySelector('[data-testid="md-table-scroll-box"]')!.className.includes("overflow-x-auto"));
    }
  );

  await suite.test(
    "11. AgentMarkdownRenderer 回归：过滤中文引导冒号句、英文句点句、行内块级公式与多句粗体说明，同时保留版本号标题和中文序号小标题",
    async () => {
      const md = [
        "以下是为您筛选出的合肥市升轨影像如下：",
        "",
        "| A | B |",
        "| --- | --- |",
        "| 1 | 2 |",
        "",
        "Here are the 14 scenes.",
        "",
        "| Scene | Track |",
        "| --- | --- |",
        "| S1A | 142 |",
        "",
        "一、公式说明 $$\\Delta \\phi = 0$$",
        "",
        "| 变量 | 含义 |",
        "| --- | --- |",
        "| d | 形变量 |",
        "",
        "二、括号公式 \\[x = 1\\]",
        "",
        "| X | Y |",
        "| --- | --- |",
        "| 1 | 2 |",
        "",
        "**第一句。第二句**",
        "",
        "| K | V |",
        "| --- | --- |",
        "| k | v |",
        "",
        "**Summary. More details**",
        "",
        "| M | N |",
        "| --- | --- |",
        "| m | n |",
        "",
        "**Important note.**",
        "",
        "| P | Q |",
        "| --- | --- |",
        "| p | q |",
        "",
        "1. First sentence. Second sentence",
        "",
        "| R | S |",
        "| --- | --- |",
        "| r | s |",
        "",
        "1. Sentinel-1A v2.0 参数",
        "",
        "| 参数 | 取值 |",
        "| --- | --- |",
        "| 波段 | C |",
        "",
        "一、行政区边界",
        "",
        "| 字段 | 值 |",
        "| --- | --- |",
        "| 城市 | 合肥市 |",
        "",
        "**2. Sentinel-1A v2.0 参数**",
        "",
        "| 轨道 | 方向 |",
        "| --- | --- |",
        "| 142 | 升轨 |",
        "",
        "### 含公式标题 $$a + b = c$$",
        "",
        "| 项 | 值 |",
        "| --- | --- |",
        "| a | 1 |",
      ].join("\n");

      const view = render(<AgentMarkdownRenderer content={md} />);
      const tables = view.getAllByTestId("agent-markdown-table");
      assert.strictEqual(tables.length, 12);

      // 0..7 and 11 must NOT swallow preceding prose / formula / multi-sentence bold / trailing period
      const standaloneIndexes = [0, 1, 2, 3, 4, 5, 6, 7, 11];
      for (const idx of standaloneIndexes) {
        assert.ok(
          tables[idx].querySelector('[data-testid="md-table-header-row"]') === null,
          `table[${idx}] should not pair preceding non-title block`
        );
        assert.ok(
          tables[idx].querySelector('[data-testid="md-table-standalone-bar"]') !== null,
          `table[${idx}] should render compact standalone bar`
        );
      }

      // Confirm prose sentences stay <p> elements
      assert.ok(view.getByText("以下是为您筛选出的合肥市升轨影像如下：").tagName === "P");
      assert.ok(view.getByText("Here are the 14 scenes.").tagName === "P");
      assert.ok(view.getByText("第一句。第二句").tagName === "STRONG");
      assert.ok(view.getByText("Summary. More details").tagName === "STRONG");
      assert.ok(view.getByText("Important note.").tagName === "STRONG");

      // 8: valid version-token single-item ol title ("1. Sentinel-1A v2.0 参数")
      const t8Header = tables[8].querySelector('[data-testid="md-table-header-row"]');
      assert.ok(t8Header !== null);
      assert.ok((t8Header!.querySelector("ol li")?.textContent || "").includes("Sentinel-1A v2.0 参数"));
      assert.ok(tables[8].querySelector('[data-testid="md-table-standalone-bar"]') === null);

      // 9: valid concise Chinese section heading ("一、行政区边界")
      const t9Header = tables[9].querySelector('[data-testid="md-table-header-row"]');
      assert.ok(t9Header !== null);
      assert.ok((t9Header!.textContent || "").includes("一、行政区边界"));
      assert.ok(tables[9].querySelector('[data-testid="md-table-standalone-bar"]') === null);

      // 10: valid bold version-token title ("**2. Sentinel-1A v2.0 参数**")
      const t10Header = tables[10].querySelector('[data-testid="md-table-header-row"]');
      assert.ok(t10Header !== null);
      assert.ok((t10Header!.querySelector("strong")?.textContent || "").includes("2. Sentinel-1A v2.0 参数"));
      assert.ok(tables[10].querySelector('[data-testid="md-table-standalone-bar"]') === null);
    }
  );
});
