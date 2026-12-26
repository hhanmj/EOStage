import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import React from "react";
import { cleanup, fireEvent, render, within } from "@testing-library/react";
import { I18nProvider } from "@/i18n";
import {
  ArtifactContextMenu,
  clampContextMenuPosition,
  formatArtifactSize,
  splitFilenameForMiddleTruncate,
  type ArtifactActionKind,
  type ArtifactContextMenuItem,
} from "./ArtifactContextMenu";

afterEach(() => {
  cleanup();
});

const SAMPLE_ITEM: ArtifactContextMenuItem = {
  path: "/tmp/eostage/deformation_map.png",
  filename: "deformation_map.png",
  format: "png",
  sizeBytes: 1_572_864,
};

test("clampContextMenuPosition flips and clamps inside viewport padding", () => {
  const flipped = clampContextMenuPosition(1270, 790, 248, 336, 1280, 800);
  assert.ok(flipped.left <= 1280 - 248 - 8);
  assert.ok(flipped.top <= 800 - 336 - 8);
  assert.ok(flipped.left >= 8);
  assert.ok(flipped.top >= 8);

  const clampedOrigin = clampContextMenuPosition(-20, -10, 248, 336, 1280, 800);
  assert.equal(clampedOrigin.left, 8);
  assert.equal(clampedOrigin.top, 8);
});

test("formatArtifactSize formats bytes human-readably", () => {
  assert.equal(formatArtifactSize(512), "512 B");
  assert.equal(formatArtifactSize(2048), "2.0 KB");
  assert.equal(formatArtifactSize(1_572_864), "1.5 MB");
  assert.equal(formatArtifactSize(null), "—");
});

test("splitFilenameForMiddleTruncate preserves extensions cleanly", () => {
  assert.deepEqual(splitFilenameForMiddleTruncate("displacement_summary.csv"), {
    stem: "displacement_summary",
    tail: ".csv",
  });
  assert.deepEqual(splitFilenameForMiddleTruncate("S1A_IW_SLC_long_name_final.tif"), {
    stem: "S1A_IW_SLC_long_name_final",
    tail: ".tif",
  });
  assert.deepEqual(splitFilenameForMiddleTruncate(".gitignore"), {
    stem: ".gitignore",
    tail: "",
  });
  assert.deepEqual(splitFilenameForMiddleTruncate("README"), {
    stem: "README",
    tail: "",
  });
});

test("ArtifactContextMenu portals to document.body with read-only header and all 8 actions", () => {
  const actions: ArtifactActionKind[] = [];
  let closed = 0;

  const view = render(
    <I18nProvider initialLocale="en">
      <div data-testid="host-container">
        <ArtifactContextMenu
          open
          anchorX={120}
          anchorY={140}
          item={SAMPLE_ITEM}
          onClose={() => {
            closed += 1;
          }}
          onAction={(action) => {
            actions.push(action);
          }}
        />
      </div>
    </I18nProvider>,
  );

  const host = view.getByTestId("host-container");
  // Zero layout shift: menu MUST portal into document.body, NOT inside host container.
  assert.ok(host.querySelector('[data-testid="artifact-context-menu"]') === null);

  const menu = document.body.querySelector('[data-testid="artifact-context-menu"]') as HTMLElement;
  assert.ok(menu !== null);
  assert.equal(menu.style.position, "fixed");

  const header = within(menu).getByTestId("artifact-context-menu-header");
  assert.match(header.textContent ?? "", /deformation_map\.png/);
  assert.match(header.textContent ?? "", /PNG/);
  assert.match(header.textContent ?? "", /1\.5 MB/);

  const expectedActions: ArtifactActionKind[] = [
    "preview",
    "open_default",
    "open_with",
    "copy_file",
    "copy_path",
    "save_as",
    "reveal",
    "open_terminal",
  ];

  for (const act of expectedActions) {
    const btn = within(menu).getByTestId(`artifact-menu-action-${act}`);
    if (act === "copy_file") {
      assert.match(btn.textContent ?? "", /复制文件|Copy File/);
      assert.ok(btn.getAttribute("title")?.length);
    }
    fireEvent.click(btn);
  }

  assert.deepEqual(actions, expectedActions);
  assert.equal(closed, expectedActions.length);
});

test("ArtifactContextMenu closes on Escape key", () => {
  let closed = 0;
  render(
    <I18nProvider initialLocale="zh-CN">
      <ArtifactContextMenu
        open
        anchorX={50}
        anchorY={50}
        item={SAMPLE_ITEM}
        onClose={() => {
          closed += 1;
        }}
        onAction={() => {}}
      />
    </I18nProvider>,
  );

  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(closed, 1);
});

test("ArtifactContextMenu closes on capture scroll outside menu and window blur", () => {
  let closed = 0;
  const view = render(
    <I18nProvider initialLocale="en">
      <div data-testid="scroll-container">
        <ArtifactContextMenu
          open
          anchorX={80}
          anchorY={80}
          item={SAMPLE_ITEM}
          onClose={() => {
            closed += 1;
          }}
          onAction={() => {}}
        />
      </div>
    </I18nProvider>,
  );

  // Scrolling inside the menu itself must NOT dismiss it.
  const menu = document.body.querySelector('[data-testid="artifact-context-menu"]') as HTMLElement;
  menu.dispatchEvent(new Event("scroll", { bubbles: false }));
  assert.equal(closed, 0);

  // Non-bubbling scroll event on a nested container MUST dismiss via capture listener.
  const container = view.getByTestId("scroll-container");
  container.dispatchEvent(new Event("scroll", { bubbles: false }));
  assert.equal(closed, 1);

  // Window blur also dismisses the fixed portal menu.
  window.dispatchEvent(new Event("blur"));
  assert.equal(closed, 2);
});
