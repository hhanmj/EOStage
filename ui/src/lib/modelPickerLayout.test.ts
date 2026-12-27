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
    /data-testid="model-picker-models-list"\s+className="[^"]*(?<=["\s])h-\[240px\](?=["\s])[^"]*\bmin-h-0\b[^"]*\bshrink\b(?![-\w])[^"]*\boverflow-y-auto\b/,
    "model list must use strict fixed height h-[240px] with min-h-0 shrink and overflow-y-auto",
  );
  assert.match(
    source,
    /data-testid="model-picker-channels-list"\s+className="[^"]*(?<=["\s])h-\[276px\](?=["\s])[^"]*\bmin-h-0\b[^"]*\bshrink\b(?![-\w])[^"]*\boverflow-y-auto\b/,
    "channel list must use strict fixed height h-[276px] with min-h-0 shrink and overflow-y-auto",
  );
  assert.doesNotMatch(
    source,
    /data-testid="model-picker-(?:models|channels)-list"\s+className="[^"]*\bshrink-0\b/,
    "list containers must not use shrink-0 or they clip the footer when clamped by viewport maxHeight",
  );
  assert.doesNotMatch(
    source,
    /data-testid="model-picker-(?:models|channels)-list"\s+className="[^"]*\bmax-h-\[/,
    "model and channel lists must never use dynamic max-h that causes vertical jumping",
  );
  assert.match(
    source,
    /data-testid="model-picker-channels-pane"[\s\S]{0,200}?className="[^"]*\bmin-h-0\b[^"]*\bshrink\b(?![-\w])[^"]*\boverflow-hidden\b/,
    "channels pane must allow flex shrinking under outer card maxHeight",
  );
  assert.match(
    source,
    /data-testid="model-picker-models-pane"[\s\S]{0,200}?className="[^"]*\bmin-h-0\b[^"]*\bshrink\b(?![-\w])[^"]*\boverflow-hidden\b/,
    "models pane must allow flex shrinking under outer card maxHeight",
  );
  assert.match(
    source,
    /className="relative flex min-h-0 shrink flex-col"/,
    "model list wrapper must allow flex shrinking under outer card maxHeight",
  );
  assert.match(
    source,
    /className="flex h-\[316px\] min-h-0 shrink items-center justify-center p-4"/,
    "empty channel fallback must allow flex shrinking under outer card maxHeight",
  );
});

test("model picker preserves widened trigger label for long model names", () => {
  assert.match(
    source,
    /max-w-\[220px\] @min-\[480px\]:max-w-\[240px\] @min-\[680px\]:max-w-\[260px\]/,
    "trigger container must preserve container-query widened max-w-[220px]..260px",
  );
  assert.match(
    source,
    /data-testid="agent-model-picker-label"[\s\S]*?title=\{fullLabel\}/,
    "trigger label must keep full model title tooltip",
  );
});
