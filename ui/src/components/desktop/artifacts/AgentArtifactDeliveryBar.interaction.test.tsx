import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor, within } from "@testing-library/react";
import { I18nProvider } from "@/i18n";
import type { AgentExportCard } from "@/lib/generated/v3-contracts";
import { AgentArtifactDeliveryBar } from "./AgentArtifactDeliveryBar";

afterEach(() => {
  cleanup();
});

const IMG_CARD: AgentExportCard = {
  filename: "velocity.png",
  format: "png",
  path: "/tmp/out/velocity.png",
  size_bytes: 20480,
};

const CSV_CARD: AgentExportCard = {
  filename: "points.csv",
  format: "csv",
  path: "/tmp/out/points.csv",
  size_bytes: 4096,
};

test("AgentArtifactDeliveryBar renders top utility bar, thumbnails, copy-all, folder, refresh, and context menu", async () => {
  const previewed: string[] = [];
  let copiedBatch: string[] = [];
  let revealedDir = "";
  let statCalls = 0;
  let thumbCalls = 0;

  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <AgentArtifactDeliveryBar
        files={[IMG_CARD, IMG_CARD, CSV_CARD]}
        onPreviewArtifact={(f) => previewed.push(f.path)}
        onCopyFiles={async (paths) => {
          copiedBatch = paths;
          return { ok: true, count: paths.length };
        }}
        onRevealDirectory={async (dir) => {
          revealedDir = dir;
        }}
        onStatFiles={async (paths) => {
          statCalls += 1;
          return {
            ok: true,
            items: paths.map((p) => ({
              path: p,
              file_name: p.split("/").pop() ?? "",
              directory: "/tmp/out",
              extension: p.endsWith(".png") ? "png" : "csv",
              size_bytes: p.endsWith(".png") ? 20480 : 4096,
              modified_at_ms: Date.now(),
              category: p.endsWith(".png") ? "image" : "table",
              exists: !p.endsWith(".csv"),
            })),
          };
        }}
        onLoadThumbnail={async (path) => {
          thumbCalls += 1;
          return {
            ok: true,
            path,
            data_url: "data:image/png;base64,iVBORw0KGgo=",
            width: 36,
            height: 36,
            natural_width: 100,
            natural_height: 100,
            fallback_reason: null,
          };
        }}
      />
    </I18nProvider>,
  );

  // Deduplicated to 2 cards with uniform h-12 height and indivisible extension tail
  const cards = view.getAllByTestId("exported-file-link");
  assert.equal(cards.length, 2);
  assert.ok(cards[0].className.includes("h-12"));
  assert.ok(cards[1].className.includes("h-12"));
  const csvTail = Array.from(cards[1].querySelectorAll("span")).find(
    (el) => el.textContent === ".csv",
  );
  assert.ok(csvTail !== undefined);
  assert.ok(csvTail.className.includes("shrink-0"));

  await waitFor(() => {
    assert.ok(thumbCalls >= 1);
  });

  // Single click opens preview handler
  fireEvent.click(within(cards[0]).getByRole("button", { name: /velocity\.png/ }));
  assert.deepEqual(previewed, [IMG_CARD.path]);

  // Utility bar: Copy All
  fireEvent.click(view.getByTestId("artifact-bar-copy-all"));
  await waitFor(() => {
    assert.deepEqual(copiedBatch, [IMG_CARD.path, CSV_CARD.path]);
    assert.ok(view.queryByTestId("artifact-delivery-copied-pill") !== null);
  });

  // Utility bar: Folder
  fireEvent.click(view.getByTestId("artifact-bar-folder"));
  await waitFor(() => {
    assert.equal(revealedDir, "/tmp/out");
  });

  // Utility bar: Refresh updates existence state
  fireEvent.click(view.getByTestId("artifact-bar-refresh"));
  await waitFor(() => {
    assert.equal(statCalls, 1);
    assert.match(cards[1].textContent ?? "", /已移除/);
  });

  // Right-click opens portal context menu with 0px shift
  fireEvent.contextMenu(cards[0], { clientX: 200, clientY: 220 });
  await waitFor(() => {
    assert.ok(document.body.querySelector('[data-testid="artifact-context-menu"]') !== null);
  });
});
