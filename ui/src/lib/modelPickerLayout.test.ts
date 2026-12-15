import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const componentPath = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../components/desktop/AgentModelPicker.tsx",
);
const source = fs.readFileSync(componentPath, "utf8");

test("model picker panes hug content and align at the top instead of stretching", () => {
  assert.match(
    source,
    /sp-popover-blur-in[^"\n]*\bitems-start\b/,
    "the split popover must top-align independently sized panes",
  );
  assert.doesNotMatch(source, /\bitems-stretch\b/, "panes must not stretch to the taller column");

  const contentHuggingPaneClasses = source.match(/"flex h-auto[^"\n]*\bself-start\b[^"\n]*"/g) ?? [];
  assert.equal(contentHuggingPaneClasses.length, 2, "both provider and model panes must use h-auto and self-start");
});

test("model picker owns no fixed pane-height empty-void trap", () => {
  assert.doesNotMatch(source, /\bPANE_HEIGHT\b|\bpaneHeight\b/, "placement estimation must not impose a fixed pane height");
  assert.doesNotMatch(source, /style=\{\{\s*height:\s*`\$\{paneHeight\}/, "panes must not receive an inline fixed height");
  assert.doesNotMatch(source, /model-picker-(?:channels|models)-pane[^`]*min-h-\[/, "panes must not reserve a tall minimum height");
});

test("provider and model lists have independent content-aware scroll caps", () => {
  assert.match(
    source,
    /data-testid="model-picker-channels-list"\s+className="[^"]*max-h-\[300px\][^"]*overflow-y-auto/,
    "the provider list must scroll only after reaching its content-aware cap",
  );
  assert.match(
    source,
    /data-testid="model-picker-models-list"\s+className="[^"]*max-h-\[260px\][^"]*overflow-y-auto/,
    "the model list must show short catalogs fully and scroll only after reaching its cap",
  );
  assert.match(
    source,
    /data-testid="model-picker-channels-list"[^>]*className="[^"]*\bmin-h-0\b[^"]*\bshrink\b/,
    "the provider list must be allowed to shrink when the viewport cap is smaller",
  );
  assert.match(
    source,
    /data-testid="model-picker-models-list"[^>]*className="[^"]*\bmin-h-0\b[^"]*\bshrink\b/,
    "the model list must be allowed to shrink when the viewport cap is smaller",
  );
});
