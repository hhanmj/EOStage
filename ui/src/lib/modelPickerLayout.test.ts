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

test("model picker is 100% click-only with zero hover auto-open or hover channel switching", () => {
  assert.doesNotMatch(source, /\bhandleTriggerEnter\b/, "trigger hover-open handler must be removed");
  assert.doesNotMatch(source, /\bhoverOpenTimerRef\b|\bhoverArmedRef\b|\bcancelHoverOpen\b/, "hover timers must be removed");
  assert.doesNotMatch(source, /\bonMouseEnter\b/, "neither trigger nor channel rows may react to mouseEnter");
});

test("model picker uses a single w-[320px] card with strict fixed heights and zero max-h jumping", () => {
  assert.match(
    source,
    /data-testid="model-picker-card"[\s\S]*?w-\[320px\]/,
    "single popover card must be fixed at w-[320px]",
  );
  assert.match(
    source,
    /data-testid="model-picker-models-list"\s+className="[^"]*(?<=["\s])h-\[240px\](?=["\s])[^"]*\boverflow-y-auto\b/,
    "model list must use strict fixed height h-[240px] with overflow-y-auto",
  );
  assert.match(
    source,
    /data-testid="model-picker-channels-list"\s+className="[^"]*(?<=["\s])h-\[276px\](?=["\s])[^"]*\boverflow-y-auto\b/,
    "channel list must use strict fixed height h-[276px] matching h-9 search + h-[240px] models",
  );
  assert.doesNotMatch(
    source,
    /data-testid="model-picker-(?:models|channels)-list"\s+className="[^"]*\bmax-h-\[/,
    "model and channel lists must never use dynamic max-h that causes vertical jumping",
  );
});

test("model picker preserves widened trigger label for long model names", () => {
  assert.match(
    source,
    /max-w-\[220px\] sm:max-w-\[260px\]/,
    "trigger container and label must preserve widened max-w-[220px] sm:max-w-[260px]",
  );
});
