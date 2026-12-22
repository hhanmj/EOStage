import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { render, cleanup, fireEvent } from "../../test-utils/render-harness";
import { AgentConclusionCard } from "./AgentConclusionCard";
import type { StreamConclusionItem } from "../../shell/api/agentStreamLogic";

test.afterEach(() => {
  cleanup();
});

test("W5-6 R5 (A): AgentConclusionCard 折叠重复 json 代码块交互测试", async (suite) => {
  await suite.test(
    "1. 带 ```json 块：正文不含 ```json，默认显示「展开详情」(aria-expanded=false)，点击展开显示原始 JSON（含 claims），再点收起",
    () => {
      const itemWithJson: StreamConclusionItem = {
        kind: "conclusion",
        seq: 1,
        run_id: "run-w56-c1",
        text: '检索已完成，共命中 3 景影像。\n```json\n{"text":"检索已完成","claims":[]}\n```',
        claims: [],
      };

      const view = render(<AgentConclusionCard item={itemWithJson} />);
      assert.ok(view.getByText("检索已完成，共命中 3 景影像。"));
      assert.ok(
        !view.container.textContent?.includes("```json"),
        "默认收起时卡片文本不得包含 ```json"
      );

      const expandBtn = view.getByRole("button", { name: "展开详情" });
      assert.strictEqual(expandBtn.getAttribute("aria-expanded"), "false");

      fireEvent.click(expandBtn);

      const collapseBtn = view.getByRole("button", { name: "收起详情" });
      assert.strictEqual(collapseBtn.getAttribute("aria-expanded"), "true");
      assert.ok(
        view.container.textContent?.includes('"claims"'),
        "展开详情后应包含原始 JSON 内容中的 claims"
      );

      fireEvent.click(collapseBtn);
      assert.ok(view.getByRole("button", { name: "展开详情" }));
      assert.ok(
        !view.container.textContent?.includes('"claims"'),
        "再次收起后不应显示原始 JSON 内容"
      );
    }
  );

  await suite.test("2. 无 ```json 块：不渲染「展开详情」按钮，正文原样显示", () => {
    const itemPlain: StreamConclusionItem = {
      kind: "conclusion",
      seq: 2,
      run_id: "run-w56-c2",
      text: "无代码块的普通结论正文",
      claims: [],
    };

    const view = render(<AgentConclusionCard item={itemPlain} />);
    assert.ok(view.getByText("无代码块的普通结论正文"));
    assert.strictEqual(view.queryByRole("button", { name: "展开详情" }), null);
    assert.strictEqual(view.queryByRole("button", { name: "收起详情" }), null);
  });

  await suite.test(
    "3. P1 SourceLedger 胶囊：20 条原始检索候选（含未读内容农场链接）收敛为默认折叠单行胶囊，仅展示已读/已引用来源",
    () => {
      const mkHost = (...parts: string[]) => parts.join(".");
      const mkHttps = (host: string, suffix: string) => ["https:", "", host, suffix].join("/");
      const spamHosts = [
        mkHost("wenku", "baidu", "com"),
        mkHost("jingyan", "baidu", "com"),
        mkHost("sohu", "com"),
        mkHost("blog", "csdn", "net"),
      ];
      const nasaHost = mkHost("nisar", "jpl", "nasa", "gov");
      const asfHost = mkHost("asf", "alaska", "edu");
      const rawTwenty = Array.from({ length: 20 }, (_, i) => {
        const idx = i + 1;
        if (idx === 7) {
          return {
            source_id: "S7",
            url: mkHttps(nasaHost, "mission"),
            domain: nasaHost,
            title: "NISAR Mission Overview",
            provider: "duckduckgo",
            fetched: true,
            cited: true,
          };
        }
        if (idx === 12) {
          return {
            source_id: "S12",
            url: mkHttps(asfHost, "datasets"),
            domain: asfHost,
            title: "ASF DAAC NISAR Products",
            provider: "duckduckgo",
            fetched: true,
            cited: false,
          };
        }
        const h = spamHosts[i % spamHosts.length]!;
        return {
          source_id: `S${idx}`,
          url: mkHttps(h, `p-${idx}`),
          domain: h,
          title: `无关资源管理器帖子 #${idx}`,
          provider: "duckduckgo",
          fetched: false,
          cited: false,
        };
      });

      const itemWith20: StreamConclusionItem = {
        kind: "conclusion",
        seq: 3,
        run_id: "run-p1-sources",
        text: "NISAR 采用 L/S 双频雷达并于 12 天周期重访 [S7]。",
        claims: [],
        web_sources: rawTwenty,
      };

      const view = render(<AgentConclusionCard item={itemWith20} showActionBar={false} />);
      const pill = view.getByTestId("agent-web-sources-toggle");
      assert.strictEqual(pill.getAttribute("aria-expanded"), "false", "默认必须为单行折叠胶囊");
      assert.ok(pill.textContent?.includes("已参考 2 条来源"), `实际胶囊文案：${pill.textContent}`);
      assert.strictEqual(view.queryByTestId("agent-web-sources-list"), null);

      fireEvent.click(pill);
      assert.strictEqual(pill.getAttribute("aria-expanded"), "true");
      assert.ok(view.getByTestId("verified-web-source-S7"));
      assert.ok(view.getByTestId("verified-web-source-S12"));
      assert.ok(view.getByTestId("verified-web-source-fetched-S7"));
      assert.ok(view.getByTestId("verified-web-source-fetched-S12"));
      assert.strictEqual(view.queryByTestId("verified-web-source-S1"), null);
      assert.strictEqual(view.queryByTestId("verified-web-source-S20"), null);
    }
  );
});
