import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider } from "@/i18n";
import type { AgentExportCard } from "@/lib/generated/v3-contracts";
import type { FilePreviewPayloadResult } from "@/lib/bridge";
import { ArtifactFilesPanel } from "./ArtifactFilesPanel";

afterEach(() => {
  cleanup();
});

const PNG_NO_FORMAT: AgentExportCard = {
  filename: "coh_plot.png",
  format: "",
  path: "/tmp/demo/coh_plot.png",
  size_bytes: 12000,
};

const CSV_FILE: AgentExportCard = {
  filename: "stats.csv",
  format: "csv",
  path: "/tmp/demo/stats.csv",
  size_bytes: 400,
};

const MD_FILE: AgentExportCard = {
  filename: "summary.md",
  format: "md",
  path: "/tmp/demo/summary.md",
  size_bytes: 800,
};

test("ArtifactFilesPanel filters categories, infers empty format from filename, and renders localized zoom + table + markdown previews", async () => {
  const thumbPaths: string[] = [];
  let selected = PNG_NO_FORMAT.path;

  const mockPreview = async (path: string): Promise<FilePreviewPayloadResult> => {
    if (path.endsWith(".png")) {
      return {
        ok: true,
        kind: "image",
        path,
        data_url: "data:image/png;base64,iVBORw0KGgo=",
        natural_width: 320,
        natural_height: 240,
        size_bytes: 12000,
      };
    }
    if (path.endsWith(".csv")) {
      return {
        ok: true,
        kind: "table",
        path,
        headers: ["id", "val"],
        rows: [["1", "0.85"]],
        total_rows_estimate: 1,
        truncated: false,
      };
    }
    return {
      ok: true,
      kind: "text",
      path,
      content: "# Summary Report\nAll checks ok.",
      truncated: false,
      size_bytes: 800,
      language_hint: "markdown",
    };
  };

  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <ArtifactFilesPanel
        files={[PNG_NO_FORMAT, CSV_FILE, MD_FILE]}
        selectedPath={selected}
        onSelectPath={(p) => {
          selected = p;
        }}
        onPreviewFile={mockPreview}
        onLoadThumbnail={async (path) => {
          thumbPaths.push(path);
          return { ok: true, data_url: "data:image/png;base64,iVBORw0KGgo=" };
        }}
      />
    </I18nProvider>,
  );

  // Empty format on PNG_NO_FORMAT falls back to .png -> thumbnail requested and PNG label rendered.
  await waitFor(() => {
    assert.ok(thumbPaths.includes(PNG_NO_FORMAT.path));
    assert.match(view.getAllByTestId("files-panel-list-item")[0].textContent ?? "", /PNG/);
  });

  // Image zoom toggle shows localized Chinese label ("适应") instead of hardcoded English "Fit".
  await waitFor(() => {
    assert.ok(view.queryByRole("button", { name: "100%" }) !== null);
  });
  fireEvent.click(view.getByRole("button", { name: "100%" }));
  await waitFor(() => {
    assert.ok(view.queryByRole("button", { name: "适应" }) !== null);
  });

  // Filter by Table -> only CSV remains.
  fireEvent.click(view.getByRole("button", { name: "表格" }));
  assert.equal(view.getAllByTestId("files-panel-list-item").length, 1);
  assert.match(view.getAllByTestId("files-panel-list-item")[0].textContent ?? "", /stats\.csv/);

  // Filter by All + search query -> Markdown matches.
  fireEvent.click(view.getByRole("button", { name: "全部" }));
  fireEvent.change(view.getByTestId("files-panel-search"), { target: { value: "summary" } });
  assert.equal(view.getAllByTestId("files-panel-list-item").length, 1);
  assert.match(view.getAllByTestId("files-panel-list-item")[0].textContent ?? "", /summary\.md/);
});

test("ArtifactFilesPanel shows missing status after refresh when stat marks file absent", async () => {
  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <ArtifactFilesPanel
        files={[CSV_FILE]}
        selectedPath={CSV_FILE.path}
        onSelectPath={() => {}}
        onPreviewFile={async () => ({ ok: false, error: "missing" })}
        onStatFiles={async (paths) => ({
          ok: true,
          items: paths.map((p) => ({
            path: p,
            file_name: "stats.csv",
            directory: "/tmp/demo",
            extension: "csv",
            size_bytes: 0,
            modified_at_ms: null,
            category: "table",
            exists: false,
          })),
        })}
      />
    </I18nProvider>,
  );

  fireEvent.click(view.getByRole("button", { name: "刷新" }));
  await waitFor(() => {
    assert.match(view.getByTestId("files-panel-list-item").textContent ?? "", /已移除/);
  });
});
