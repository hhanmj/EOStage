import test from "node:test";
import assert from "node:assert/strict";
import {
  resolvePanelOpen,
  resolvePanelTab,
} from "./agentPanelLogic.ts";

test("agentPanelLogic supports files built-in tab and file-preview intent", () => {
  assert.strictEqual(resolvePanelTab("files"), "files");
  assert.strictEqual(resolvePanelTab("map"), "map");
  assert.strictEqual(resolvePanelTab("results"), "results");
  assert.strictEqual(resolvePanelTab("task"), "task");
  assert.strictEqual(resolvePanelTab("unknown-tab"), "map");

  assert.strictEqual(
    resolvePanelOpen({
      requested: false,
      viewportWidth: 1440,
      openIntent: "file-preview",
    }),
    true,
  );
  assert.strictEqual(
    resolvePanelOpen({
      requested: false,
      viewportWidth: 1024,
      openIntent: "file-preview",
    }),
    true,
  );
});
