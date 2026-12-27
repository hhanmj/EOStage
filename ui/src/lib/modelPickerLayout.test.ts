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

test("model picker is 100% click-only with zero hover handlers and zero separate channel subpage", () => {
  assert.doesNotMatch(source, /\bhandleTriggerEnter\b/, "trigger hover-open handler must be removed");
  assert.doesNotMatch(source, /\bhoverOpenTimerRef\b|\bhoverArmedRef\b|\bcancelHoverOpen\b/, "hover timers must be removed");
  assert.doesNotMatch(source, /\bonMouseEnter\b|\bonMouseLeave\b/, "neither trigger, groups, nor model rows may react to hover");
  assert.doesNotMatch(source, /\bpickerView\b|model-picker-channels-pane|model-picker-active-channel-header/, "separate channel subpage must be removed");
});

test("model picker uses a single w-[312px] grouped card with content-fitting max-h-[280px] list and visible scrollbar", () => {
  assert.match(
    source,
    /const SINGLE_CARD_WIDTH = 312;/,
    "single popover card nominal width must be 312px",
  );
  assert.match(
    source,
    /const MIN_CARD_WIDTH = 276;/,
    "single popover card minimum width must be 276px",
  );
  assert.match(
    source,
    /data-testid="model-picker-card"[\s\S]*?w-\[312px\]/,
    "single popover card must default to w-[312px]",
  );
  assert.match(
    source,
    /data-testid="model-picker-models-list"\s+className="[^"]*\beo-visible-scrollbar\b[^"]*\bmax-h-\[280px\][^"]*\bmin-h-0\b[^"]*\bflex-1\b[^"]*\boverflow-y-auto\b/,
    "model list must use eo-visible-scrollbar with content-fitting max-h-[280px] min-h-0 flex-1 overflow-y-auto",
  );
  assert.doesNotMatch(
    source,
    /\bh-\[(?:240|276|316)px\]/,
    "model picker must not lock list height to fixed h-[240px]/h-[276px]/h-[316px] blank-void containers",
  );
  assert.doesNotMatch(
    source,
    /data-testid="model-picker-models-list"\s+className="[^"]*\bshrink-0\b/,
    "list container must not use shrink-0 or it clips the footer when clamped by viewport maxHeight",
  );
  assert.match(
    source,
    /data-testid="model-picker-models-pane"[\s\S]{0,200}?className="[^"]*\bmin-h-0\b[^"]*\bflex-1\b[^"]*\boverflow-hidden\b/,
    "models pane must allow flex shrinking under outer card maxHeight",
  );
  assert.doesNotMatch(
    source,
    /\btext-\[(?:9|10)px\]/,
    "model picker must obey the >= 12px typography floor",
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
