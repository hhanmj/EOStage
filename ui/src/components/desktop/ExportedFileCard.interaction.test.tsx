import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, getCurrentLocale, setCurrentLocale } from "../../i18n";
import { ExportedFileCard } from "./ExportedFileCard";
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

test("AgentToolGroupCard renders the exported file card inside the tool row", () => {
  const group = {
    kind: "tool_group" as const,
    run_id: "run-1",
    rounds: [
      {
        call_id: "call-1",
        tool_id: "export_local_table",
        status: "done" as const,
        export_card: CARD,
      },
    ],
    status: "done" as const,
  } as unknown as StreamToolGroupItem;
  const { container } = render(
    <I18nProvider locale="zh-CN">
      <AgentToolGroupCard item={group} defaultExpanded />
    </I18nProvider>,
  );
  assert.ok(
    container.querySelector('[data-testid="exported-file-card"]'),
    "the tool row must render the exported file card",
  );
  assert.ok(
    container.querySelector('[data-testid="btn-export-card-open"]'),
  );
  assert.ok(
    container.querySelector('[data-testid="btn-export-card-reveal"]'),
  );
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
