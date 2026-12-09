import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor, within } from "@testing-library/react";
import { I18nProvider, getCurrentLocale, setCurrentLocale } from "../../i18n";
import { ExportedFileCard } from "./ExportedFileCard";
import { AgentConclusionCard } from "./AgentConclusionCard";
import { AgentToolGroupCard } from "./AgentToolGroupCard";
import type { StreamToolGroupItem } from "../../shell/api/agentStreamLogic";

const CARD = {
  path: "/Users/me/Downloads/scenes_1.csv",
  filename: "scenes_1.csv",
  format: "csv",
  row_count: 3,
  feature_count: null,
  size_bytes: 128,
  renamed_from_existing: true,
};

test.afterEach(() => {
  cleanup();
  window.localStorage.removeItem("eostage.shell.locale");
  setCurrentLocale("zh-CN");
});

test("ExportedFileCard renders filename, format badge, size and localized actions", () => {
  let opened = "";
  let revealed = "";
  const { container, getByText } = render(
    <I18nProvider locale="zh-CN">
      <ExportedFileCard
        card={CARD as never}
        onOpenFile={(path) => {
          opened = path;
        }}
        onRevealFile={(path) => {
          revealed = path;
        }}
      />
    </I18nProvider>,
  );
  assert.ok(container.querySelector('[data-testid="exported-file-card"]'));
  assert.equal(getByText("scenes_1.csv").textContent, "scenes_1.csv");
  assert.ok(container.querySelector('[data-testid="exported-file-format-badge"]'));
  assert.ok(container.querySelector('[data-testid="exported-file-size"]'));
  assert.ok(container.querySelector('[data-testid="exported-file-path"]'));
  const open = container.querySelector('[data-testid="btn-export-card-open"]') as HTMLButtonElement;
  const reveal = container.querySelector('[data-testid="btn-export-card-reveal"]') as HTMLButtonElement;
  assert.ok(open);
  assert.ok(reveal);
  assert.equal(getByText("打开文件").textContent, "打开文件");
  assert.equal(getByText("打开所在文件夹").textContent, "打开所在文件夹");
  fireEvent.click(open);
  fireEvent.click(reveal);
  assert.equal(opened, CARD.path);
  assert.equal(revealed, CARD.path);
});

test("batch Markdown card shows the filtered scene count and opens the real path", () => {
  let opened = "";
  const path = "/Users/me/Downloads/hefei_s1_summary.md";
  const { container, getByText } = render(
    <I18nProvider locale="zh-CN">
      <ExportedFileCard
        card={{ ...CARD, path, filename: "hefei_s1_summary.md", format: "md", row_count: 12 } as never}
        onOpenFile={(value) => {
          opened = value;
        }}
      />
    </I18nProvider>,
  );
  assert.equal(getByText("12 行").textContent, "12 行");
  assert.equal(container.querySelector('[data-testid="exported-file-path"]')?.textContent, path);
  fireEvent.click(container.querySelector('[data-testid="btn-export-card-open"]')!);
  assert.equal(opened, path);
});

test("ExportedFileCard localizes English actions", () => {
  setCurrentLocale("en");
  try {
    window.localStorage.setItem("eostage.shell.locale", "en");
  } catch {
    // storage unavailable in some harnesses
  }
  const { container, getByText } = render(
    <I18nProvider locale="en">
      <ExportedFileCard card={CARD as never} />
    </I18nProvider>,
  );
  assert.equal(getByText("Reveal in folder").textContent, "Reveal in folder");
  assert.ok(container.querySelector('[data-testid="exported-file-card"]'));
});

test("final reply owns the exported file card and actions while the work trace keeps only activity", () => {
  setCurrentLocale("zh-CN");
  const group = {
    kind: "tool_group" as const,
    run_id: "run-1",
    seq: 2,
    rounds: [
      {
        run_id: "run-1",
        call_id: "call-1",
        tool_id: "export_local_table",
        status: "done" as const,
        export_card: CARD,
      },
    ],
    status: "done" as const,
  } as unknown as StreamToolGroupItem;
  const view = render(
    <I18nProvider locale="zh-CN">
      <AgentToolGroupCard item={group} defaultExpanded />
      <div data-testid="final-reply">
        <AgentConclusionCard
          item={{
            kind: "conclusion",
            seq: 3,
            run_id: "run-1",
            text: "已生成导出文件。",
            claims: [],
            reasoning_off_refused: false,
          }}
          exportedFiles={[CARD as never]}
          suppressThinkingHeader
        />
      </div>
    </I18nProvider>,
  );

  const trace = view.getByTestId("agent-tool-group-card");
  assert.ok(trace.querySelector('[data-testid="agent-tool-file-activity"]')?.textContent?.includes("scenes_1.csv"));
  assert.equal(trace.querySelector('[data-testid="exported-file-card"]'), null);
  assert.equal(trace.querySelector('[data-testid="btn-export-card-open"]'), null);
  assert.equal(trace.querySelector('[data-testid="btn-export-card-reveal"]'), null);

  const finalReply = within(view.getByTestId("final-reply"));
  assert.ok(finalReply.getByTestId("exported-file-card"));
  assert.ok(finalReply.getByRole("button", { name: "打开文件" }));
  assert.ok(finalReply.getByRole("button", { name: "打开所在文件夹" }));
});

test("ExportedFileCard keeps a right-click Open and Reveal fallback after direct open is blocked", async () => {
  setCurrentLocale("zh-CN");
  let revealed = "";
  const view = render(
    <I18nProvider locale="zh-CN">
      <ExportedFileCard
        card={CARD as never}
        onOpenFile={async () => {
          throw new Error("V3_LOCAL_FILE_ROOT_DENIED");
        }}
        onRevealFile={(path) => {
          revealed = path;
        }}
      />
    </I18nProvider>,
  );
  fireEvent.click(view.getByTestId("btn-export-card-open"));
  await waitFor(() => assert.ok(view.getByTestId("exported-file-card-error")));

  fireEvent.contextMenu(view.getByTestId("exported-file-card"), { clientX: 120, clientY: 80 });
  const menu = document.querySelector('[data-testid="exported-file-context-menu"]') as HTMLElement | null;
  assert.ok(menu, "right-click must open the fallback action menu");
  assert.equal(menu?.getAttribute("role"), "menu");
  assert.ok(within(menu!).getByRole("menuitem", { name: "打开文件" }));
  fireEvent.click(within(menu!).getByRole("menuitem", { name: "打开所在文件夹" }));
  assert.equal(revealed, CARD.path);
});

test("ExportedFileCard stacks an open failure below the actions", async () => {
  const { container } = render(
    <I18nProvider locale="zh-CN">
      <ExportedFileCard
        card={CARD as never}
        onOpenFile={async () => {
          throw new Error("V3_LOCAL_FILE_ROOT_DENIED");
        }}
      />
    </I18nProvider>,
  );
  fireEvent.click(container.querySelector('[data-testid="btn-export-card-open"]')!);
  await waitFor(() => {
    assert.ok(container.querySelector('[data-testid="exported-file-card-error"]'));
  });
  const error = container.querySelector('[data-testid="exported-file-card-error"]');
  assert.equal(error?.textContent, "V3_LOCAL_FILE_ROOT_DENIED");
  assert.equal(error?.getAttribute("role"), "alert");
  const card = container.querySelector('[data-testid="exported-file-card"]')!;
  assert.ok(card.classList.contains("flex-col"));
});

test("AgentToolGroupCard renders no file card for read-only tool rows", () => {
  const group = {
    kind: "tool_group" as const,
    run_id: "run-2",
    rounds: [
      {
        call_id: "call-2",
        tool_id: "scan_local_directory",
        status: "done" as const,
      },
    ],
    status: "done" as const,
  } as unknown as StreamToolGroupItem;
  const { container } = render(
    <I18nProvider locale="zh-CN">
      <AgentToolGroupCard item={group} defaultExpanded />
    </I18nProvider>,
  );
  assert.ok(!container.querySelector('[data-testid="exported-file-card"]'));
});
