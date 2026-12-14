import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { setupUser } from "../../test-utils/render-harness";
import { act, waitFor, within } from "@testing-library/react";
import { I18nProvider, setCurrentLocale } from "../../i18n";
import type { AgentExportCard } from "../../lib/generated/v3-contracts";
import type { LocalFilePreviewResult } from "../../lib/bridge";
import { AgentExportedFileResults } from "./ExportedFileCard";
import { AgentConclusionCard } from "./AgentConclusionCard";
import { AgentToolGroupCard } from "./AgentToolGroupCard";
import { ModalOverlay } from "../ui/ModalOverlay";
import type { StreamToolGroupItem } from "../../shell/api/agentStreamLogic";

const CARD: AgentExportCard = {
  path: "/Users/me/Downloads/scenes_1.csv",
  filename: "scenes_1.csv",
  format: "csv",
  row_count: 3,
  feature_count: null,
  size_bytes: 128,
  renamed_from_existing: true,
};

const MARKDOWN: AgentExportCard = {
  path: "/Users/me/Downloads/hefei_s1_summary.md",
  filename: "hefei_s1_summary.md",
  format: "md",
  row_count: 12,
  size_bytes: 512,
};

const XLSX: AgentExportCard = {
  path: "/Users/me/Downloads/scenes_1.xlsx",
  filename: "scenes_1.xlsx",
  format: "xlsx",
  row_count: 3,
  size_bytes: 4096,
};

function textPreview(content: string): LocalFilePreviewResult {
  return { ok: true, path: CARD.path, content, truncated: false, size_bytes: content.length };
}

function renderZh(ui: React.ReactElement) {
  setCurrentLocale("zh-CN");
  return render(<I18nProvider locale="zh-CN">{ui}</I18nProvider>);
}

test.afterEach(() => {
  cleanup();
  window.localStorage.removeItem("eostage.shell.locale");
  setCurrentLocale("zh-CN");
});

test("inspection drawer Escape works after focus leaves the panel", async () => {
  const view = renderZh(
    <>
      <button type="button">outside</button>
      <AgentExportedFileResults
        files={[CARD]}
        onPreviewFile={async () => textPreview("id\n1\n")}
      />
    </>,
  );
  fireEvent.click(view.getByTestId("exported-file-link"));
  await view.findByRole("dialog", { name: "scenes_1.csv" });
  const outside = view.getByRole("button", { name: "outside" });
  outside.focus();
  assert.equal(document.activeElement, outside);
  fireEvent.keyDown(outside, { key: "Escape" });
  await waitFor(() => assert.equal(view.queryByRole("dialog", { name: "scenes_1.csv" }), null));
});

test("inspection drawer ignores composing and already-prevented Escape", async () => {
  const view = renderZh(
    <>
      <button type="button">outside</button>
      <AgentExportedFileResults
        files={[CARD]}
        onPreviewFile={async () => textPreview("id\n1\n")}
      />
    </>,
  );
  fireEvent.click(view.getByTestId("exported-file-link"));
  await view.findByRole("dialog", { name: "scenes_1.csv" });
  const outside = view.getByRole("button", { name: "outside" });
  fireEvent.keyDown(outside, { key: "Escape", isComposing: true });
  assert.ok(view.getByRole("dialog", { name: "scenes_1.csv" }));
  const prevented = new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  prevented.preventDefault();
  outside.dispatchEvent(prevented);
  assert.ok(view.getByRole("dialog", { name: "scenes_1.csv" }));
});

test("inspection drawer Escape respects the top-most overlay", async () => {
  function Harness() {
    const [upper, setUpper] = React.useState(false);
    return (
      <>
        <button type="button" onClick={() => setUpper(true)}>raise upper</button>
        <AgentExportedFileResults
          files={[CARD]}
          onPreviewFile={async () => textPreview("id\n1\n")}
        />
        {upper && (
          <ModalOverlay role="dialog" aria-label="upper" closeOnEscape onClose={() => setUpper(false)}>
            <button type="button">upper</button>
          </ModalOverlay>
        )}
      </>
    );
  }
  const view = renderZh(<Harness />);
  fireEvent.click(view.getByTestId("exported-file-link"));
  await view.findByRole("dialog", { name: "scenes_1.csv" });
  fireEvent.click(view.getByRole("button", { name: "raise upper" }));
  fireEvent.keyDown(view.getByRole("button", { name: "upper" }), { key: "Escape" });
  await waitFor(() => assert.equal(view.queryByRole("dialog", { name: "upper" }), null));
  assert.ok(view.getByRole("dialog", { name: "scenes_1.csv" }));
  fireEvent.keyDown(view.getByRole("button", { name: "raise upper" }), { key: "Escape" });
  await waitFor(() => assert.equal(view.queryByRole("dialog", { name: "scenes_1.csv" }), null));
});

test("final reply renders compact accessible file links without cards, paths, or dominant actions", () => {
  const view = renderZh(
    <AgentExportedFileResults files={[CARD, CARD, MARKDOWN]} />,
  );

  const links = view.getAllByTestId("exported-file-link");
  assert.equal(links.length, 2, "duplicate export records must not duplicate file links");
  assert.equal(view.getByRole("button", { name: "预览 scenes_1.csv" }), links[0]);
  assert.equal(links[0].getAttribute("aria-haspopup"), "dialog");
  assert.equal(links[0].getAttribute("aria-expanded"), "false");
  assert.equal(view.queryByTestId("exported-file-card"), null);
  assert.equal(view.queryByTestId("exported-file-path"), null);
  assert.equal(view.queryByRole("button", { name: "在外部打开" }), null);
  assert.equal(view.queryByRole("button", { name: "打开所在文件夹" }), null);
  assert.ok(!view.container.textContent?.includes(CARD.path));
  assert.ok(!view.container.innerHTML.includes(CARD.path));
});

test("clicking a file link opens the sidebar, loads a read-only text preview, closes, and restores focus", async () => {
  const view = renderZh(
    <AgentExportedFileResults
      files={[CARD]}
      onPreviewFile={async () => textPreview("id,name\n1,alpha\n2,beta\n")}
    />,
  );
  const link = view.getByTestId("exported-file-link");
  link.focus();
  fireEvent.click(link);

  const drawer = await view.findByRole("dialog", { name: "scenes_1.csv" });
  assert.equal(drawer.getAttribute("aria-modal"), "false");
  const preview = await within(drawer).findByTestId("file-preview-text");
  assert.equal(preview.textContent, "id,name\n1,alpha\n2,beta\n");
  assert.equal(preview.getAttribute("tabindex"), "0");
  assert.ok(!drawer.textContent?.includes(CARD.path));
  assert.ok(!drawer.innerHTML.includes(CARD.path));

  fireEvent.click(within(drawer).getByTestId("agent-file-preview-drawer-close"));
  await waitFor(() => assert.equal(view.queryByTestId("agent-file-preview-drawer"), null));
  await waitFor(() => assert.equal(document.activeElement, link));
});

test("file links and drawer dismissal are keyboard accessible", async () => {
  const user = setupUser();
  const view = renderZh(
    <AgentExportedFileResults files={[CARD]} onPreviewFile={async () => textPreview("id\n1\n")} />,
  );
  const link = view.getByTestId("exported-file-link");

  await user.tab();
  assert.equal(document.activeElement, link);
  await user.keyboard("{Enter}");
  const drawer = await view.findByRole("dialog", { name: "scenes_1.csv" });
  await within(drawer).findByTestId("file-preview-text");
  await waitFor(() => {
    assert.equal(document.activeElement, within(drawer).getByTestId("agent-file-preview-drawer-close"));
  });

  await user.keyboard("{Escape}");
  await waitFor(() => assert.equal(view.queryByTestId("agent-file-preview-drawer"), null));
  await waitFor(() => assert.equal(document.activeElement, link));
});

test("unsupported XLSX shows honest metadata and an external-open fallback without loading a fake preview", async () => {
  let previewCalls = 0;
  let opened = "";
  const view = renderZh(
    <AgentExportedFileResults
      files={[XLSX]}
      onPreviewFile={async () => {
        previewCalls += 1;
        return textPreview("not a spreadsheet preview");
      }}
      onOpenFile={(path) => {
        opened = path;
      }}
    />,
  );

  fireEvent.click(view.getByTestId("exported-file-link"));
  const drawer = await view.findByRole("dialog", { name: "scenes_1.xlsx" });
  assert.equal(previewCalls, 0);
  assert.ok(within(drawer).getByTestId("file-preview-unsupported").textContent?.includes("暂不支持内联预览 XLSX"));
  assert.ok(within(drawer).getByText("3", { selector: "dd" }));
  assert.ok(within(drawer).getByText("4.0 KB", { selector: "dd" }));
  assert.equal(within(drawer).queryByTestId("file-preview-content"), null);

  await act(async () => {
    fireEvent.click(within(drawer).getByTestId("file-preview-open-externally"));
  });
  assert.equal(opened, XLSX.path);
});

test("sidebar overflow keeps external open and reveal as secondary authorized actions", async () => {
  let opened = "";
  let revealed = "";
  const view = renderZh(
    <AgentExportedFileResults
      files={[CARD]}
      onPreviewFile={async () => textPreview("id\n1\n")}
      onOpenFile={(path) => {
        opened = path;
      }}
      onRevealFile={(path) => {
        revealed = path;
      }}
    />,
  );

  fireEvent.click(view.getByTestId("exported-file-link"));
  const drawer = await view.findByRole("dialog", { name: "scenes_1.csv" });
  await within(drawer).findByTestId("file-preview-text");

  fireEvent.click(within(drawer).getByRole("button", { name: "更多文件操作" }));
  let menu = document.querySelector('[role="menu"]') as HTMLElement | null;
  assert.ok(menu);
  assert.equal(menu?.getAttribute("aria-label"), "更多文件操作");
  await act(async () => {
    fireEvent.click(within(menu!).getByRole("menuitem", { name: "在外部打开" }));
  });
  assert.equal(opened, CARD.path);

  fireEvent.click(within(drawer).getByRole("button", { name: "更多文件操作" }));
  menu = document.querySelector('[role="menu"]') as HTMLElement | null;
  assert.ok(menu);
  await act(async () => {
    fireEvent.click(within(menu!).getByRole("menuitem", { name: "打开所在文件夹" }));
  });
  assert.equal(revealed, CARD.path);
});

test("work trace keeps only compact file activity while the final reply owns links and preview actions", () => {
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
  const view = renderZh(
    <>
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
          exportedFiles={[CARD]}
          suppressThinkingHeader
        />
      </div>
    </>,
  );

  const trace = view.getByTestId("agent-tool-group-card");
  assert.ok(trace.querySelector('[data-testid="agent-tool-file-activity"]')?.textContent?.includes("scenes_1.csv"));
  assert.equal(trace.querySelector('[data-testid="exported-file-link"]'), null);
  assert.equal(trace.querySelector('[data-testid="agent-file-preview-drawer"]'), null);

  const finalReply = within(view.getByTestId("final-reply"));
  assert.ok(finalReply.getByTestId("exported-file-link"));
  assert.equal(finalReply.queryByRole("button", { name: "在外部打开" }), null);
  assert.equal(finalReply.queryByRole("button", { name: "打开所在文件夹" }), null);
});

test("each final reply owns isolated preview state with no cross-turn leakage", async () => {
  const second: AgentExportCard = {
    path: "/Users/me/Downloads/second.txt",
    filename: "second.txt",
    format: "txt",
    size_bytes: 10,
  };
  const view = renderZh(
    <>
      <div data-testid="reply-1">
        <AgentExportedFileResults files={[CARD]} onPreviewFile={async () => textPreview("first turn")} />
      </div>
      <div data-testid="reply-2">
        <AgentExportedFileResults
          files={[second]}
          onPreviewFile={async () => ({ ok: true, path: second.path, content: "second turn", truncated: false, size_bytes: 12 })}
        />
      </div>
    </>,
  );

  fireEvent.click(within(view.getByTestId("reply-1")).getByTestId("exported-file-link"));
  let drawer = await view.findByRole("dialog", { name: "scenes_1.csv" });
  assert.equal((await within(drawer).findByTestId("file-preview-text")).textContent, "first turn");
  assert.ok(!drawer.textContent?.includes("second.txt"));
  fireEvent.click(within(drawer).getByTestId("agent-file-preview-drawer-close"));
  await waitFor(() => assert.equal(view.queryByTestId("agent-file-preview-drawer"), null));

  fireEvent.click(within(view.getByTestId("reply-2")).getByTestId("exported-file-link"));
  drawer = await view.findByRole("dialog", { name: "second.txt" });
  assert.equal((await within(drawer).findByTestId("file-preview-text")).textContent, "second turn");
  assert.ok(!drawer.textContent?.includes("scenes_1.csv"));
});

test("preview failures stay in the sidebar and retry in place", async () => {
  let calls = 0;
  const view = renderZh(
    <AgentExportedFileResults
      files={[CARD]}
      onPreviewFile={async () => {
        calls += 1;
        if (calls === 1) return { ok: false, error: "V3_LOCAL_FILE_ROOT_DENIED", code: "V3_LOCAL_FILE_ROOT_DENIED" };
        return textPreview("id\n1\n");
      }}
    />,
  );

  fireEvent.click(view.getByTestId("exported-file-link"));
  const drawer = await view.findByRole("dialog", { name: "scenes_1.csv" });
  const error = await within(drawer).findByTestId("file-preview-error");
  assert.equal(error.getAttribute("role"), "alert");
  assert.ok(error.textContent?.includes("V3_LOCAL_FILE_ROOT_DENIED"));
  fireEvent.click(within(drawer).getByRole("button", { name: "重试" }));
  assert.equal((await within(drawer).findByTestId("file-preview-text")).textContent, "id\n1\n");
  assert.equal(calls, 2);
});

test("English file link and preview actions stay localized without exposing paths", async () => {
  setCurrentLocale("en");
  window.localStorage.setItem("eostage.shell.locale", "en");
  const view = render(
    <I18nProvider locale="en">
      <AgentExportedFileResults files={[CARD]} onPreviewFile={async () => textPreview("id\n1\n")} />
    </I18nProvider>,
  );
  fireEvent.click(view.getByRole("button", { name: "Preview scenes_1.csv" }));
  const drawer = await view.findByRole("dialog", { name: "scenes_1.csv" });
  await within(drawer).findByTestId("file-preview-text");
  assert.ok(within(drawer).getByRole("button", { name: "More file actions" }));
  assert.ok(!drawer.innerHTML.includes(CARD.path));
});
