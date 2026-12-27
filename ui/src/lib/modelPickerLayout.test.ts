import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const componentPath = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../components/desktop/AgentModelPicker.tsx",
);
const cssPath = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../index.css",
);
const source = fs.readFileSync(componentPath, "utf8");
const indexCss = fs.readFileSync(cssPath, "utf8");

test("model picker keeps trigger and rows click-only, top-aligns left channel card, and wires wide-mode header hover reveal", () => {
  assert.doesNotMatch(source, /\bhandleTriggerEnter\b/, "trigger hover-open handler must remain removed");
  assert.doesNotMatch(source, /\bhoverOpenTimerRef\b|\bhoverArmedRef\b|\bcancelHoverOpen\b/, "trigger hover-open timers must remain removed");
  assert.doesNotMatch(source, /\bonPointerEnter\b|\bonPointerLeave\b/, "pointer hover shortcuts must not be used");

  // Trigger button, channel rows, and model rows must stay 100% click-only (no mouse hover handlers)
  const triggerBlock = source.match(/data-testid="agent-model-picker-trigger"[\s\S]{0,1200}?>/);
  assert.ok(triggerBlock, "trigger button JSX block must exist");
  assert.doesNotMatch(
    triggerBlock[0],
    /\bonMouseEnter\b|\bonMouseLeave\b/,
    "bottom trigger button must remain strictly click-only",
  );

  const channelRowBlock = source.match(/data-testid=\{`model-picker-channel-\$\{group\.channel\.id\}`\}[\s\S]{0,600}?>/);
  assert.ok(channelRowBlock, "channel row JSX block must exist");
  assert.doesNotMatch(
    channelRowBlock[0],
    /\bonMouseEnter\b|\bonMouseLeave\b/,
    "channel rows must remain click-to-switch only (never auto-switch on hover)",
  );

  const modelRowBlock = source.match(/data-testid=\{`model-picker-model-\$\{model\.id\}`\}[\s\S]{0,700}?>/);
  assert.ok(modelRowBlock, "model row JSX block must exist");
  assert.doesNotMatch(
    modelRowBlock[0],
    /\bonMouseEnter\b|\bonMouseLeave\b/,
    "model rows must remain click-to-select only",
  );

  assert.match(
    source,
    /useState\(false\);\s*\n\s*const \[channelsPaneOpen, setChannelsPaneOpen\] = useState\(false\);/,
    "channels pane must default to collapsed (false) on open",
  );
  assert.match(source, /data-testid="model-picker-active-channel-header"/, "channel switcher header must exist");
  assert.match(source, /onMouseEnter=\{handleChannelHeaderMouseEnter\}/, "wide-mode channel header must reveal channels on hover");
  assert.match(source, /data-testid="model-picker-channels-wrapper"/, "top-aligned channel wrapper with hover bridge must exist");
  assert.match(
    source,
    /data-testid="model-picker-channels-wrapper"[\s\S]{0,350}?absolute right-full top-0 z-10 pr-2/,
    "left channel card wrapper must be strictly top-aligned (top-0 right-full pr-2)",
  );
  assert.doesNotMatch(
    source,
    /\bitems-end\b/,
    "popover container must never bottom-align the channel card via items-end",
  );
  assert.doesNotMatch(
    source,
    /\brotate-180\b/,
    "channel header chevron must remain pointing left (<) toward the channel card",
  );
  assert.match(source, /data-testid="model-picker-channels-pane"/, "channels pane must exist");
  assert.match(source, /data-testid="model-picker-back-to-models-btn"/, "narrow in-place back button must exist");
});

test("model picker uses w-[312px] models card, w-[224px] channel card, and content-fitting max-h-[216px] lists without blank void", () => {
  assert.match(
    source,
    /const MODELS_CARD_WIDTH = 312;/,
    "models card nominal width must be 312px",
  );
  assert.match(
    source,
    /const MIN_MODELS_CARD_WIDTH = 276;/,
    "models card minimum width must be 276px",
  );
  assert.match(
    source,
    /const CHANNEL_CARD_WIDTH = 224;/,
    "channel switcher card width must be 224px",
  );
  assert.match(
    source,
    /const DUAL_CARD_TOTAL_WIDTH = MODELS_CARD_WIDTH \+ DUAL_CARD_GAP \+ CHANNEL_CARD_WIDTH;/,
    "wide dual-card threshold must be 312 + 8 + 224 = 544px",
  );
  assert.match(
    source,
    /data-testid="model-picker-card"[\s\S]*?w-\[312px\] min-w-\[276px\]/,
    "models card must default to w-[312px] min-w-[276px]",
  );
  assert.match(
    source,
    /data-testid="model-picker-models-list"\s+className="[^"]*\beo-visible-scrollbar\b[^"]*\bmax-h-\[216px\][^"]*\bmin-h-0\b[^"]*\bflex-1\b[^"]*\boverflow-y-auto\b[^"]*\boverflow-x-hidden\b/,
    "model list must use eo-visible-scrollbar with content-fitting max-h-[216px] min-h-0 flex-1 overflow-y-auto overflow-x-hidden",
  );
  assert.match(
    source,
    /data-testid="model-picker-channels-list"\s+className="[^"]*\beo-visible-scrollbar\b[^"]*\bmax-h-\[216px\][^"]*\bmin-h-0\b[^"]*\bflex-1\b[^"]*\boverflow-y-auto\b[^"]*\boverflow-x-hidden\b/,
    "channel list must use eo-visible-scrollbar with content-fitting max-h-[216px] min-h-0 flex-1 overflow-y-auto overflow-x-hidden",
  );
  assert.doesNotMatch(
    source,
    /\bh-\[(?:240|276|316)px\]/,
    "model picker must not lock list height to fixed h-[240px]/h-[276px]/h-[316px] blank-void containers",
  );
  assert.doesNotMatch(
    source,
    /data-testid="model-picker-(?:models|channels)-list"\s+className="[^"]*\bshrink-0\b/,
    "list containers must not use shrink-0 or they clip the footer when clamped by viewport maxHeight",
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

test(".eo-visible-scrollbar preserves WebKit/WebView2 custom pill scrollbar without dead gutter or dark-theme token gap", () => {
  const baseBlockMatch = indexCss.match(/\.eo-visible-scrollbar\s*\{([^}]*)\}/);
  assert.ok(baseBlockMatch, ".eo-visible-scrollbar base rule must exist in index.css");
  const baseBlock = baseBlockMatch[1];

  assert.match(baseBlock, /\boverflow-y:\s*auto;/, ".eo-visible-scrollbar must enable vertical scrolling");
  assert.match(baseBlock, /\boverflow-x:\s*hidden;/, ".eo-visible-scrollbar must set overflow-x: hidden");
  assert.doesNotMatch(
    baseBlock,
    /\bscrollbar-gutter:\s*stable\b/,
    ".eo-visible-scrollbar must not reserve a permanent dead right gutter via scrollbar-gutter: stable",
  );
  assert.doesNotMatch(
    baseBlock,
    /\bscrollbar-width\s*:/,
    ".eo-visible-scrollbar must not set scrollbar-width: thin (suppresses ::-webkit-scrollbar in WKWebView/WebView2)",
  );
  assert.doesNotMatch(
    baseBlock,
    /\bscrollbar-color\s*:/,
    ".eo-visible-scrollbar must not set scrollbar-color (suppresses ::-webkit-scrollbar in WKWebView/WebView2)",
  );

  assert.match(
    indexCss,
    /\.eo-visible-scrollbar::-webkit-scrollbar\s*\{[^}]*width:\s*6px;/,
    ".eo-visible-scrollbar must keep a 6px ::-webkit-scrollbar width",
  );
  assert.match(
    indexCss,
    /\.eo-visible-scrollbar::-webkit-scrollbar-track\s*\{[^}]*background:\s*transparent;/,
    ".eo-visible-scrollbar must keep a transparent ::-webkit-scrollbar-track",
  );
  assert.match(
    indexCss,
    /\.eo-visible-scrollbar::-webkit-scrollbar-thumb\s*\{[^}]*border-radius:\s*9999px;[^}]*border:\s*1px solid transparent;[^}]*background-clip:\s*content-box;/,
    ".eo-visible-scrollbar must style a rounded pill ::-webkit-scrollbar-thumb with content-box clip",
  );

  const darkThemeBlockMatch = indexCss.match(/\[data-theme="dark"\]\s*\{([^}]*)\}/);
  assert.ok(darkThemeBlockMatch, "[data-theme=\"dark\"] token block must exist in index.css");
  assert.match(
    darkThemeBlockMatch[1],
    /--sp-scrollbar-thumb\s*:/,
    "[data-theme=\"dark\"] must define --sp-scrollbar-thumb",
  );
  assert.match(
    darkThemeBlockMatch[1],
    /--sp-scrollbar-thumb-hover\s*:/,
    "[data-theme=\"dark\"] must define --sp-scrollbar-thumb-hover",
  );

  assert.match(
    indexCss,
    /\.dark\s+\.eo-visible-scrollbar::-webkit-scrollbar-thumb,\s*\[data-theme="dark"\]\s+\.eo-visible-scrollbar::-webkit-scrollbar-thumb\s*\{[^}]*background:\s*rgba\(\s*255,\s*255,\s*255,\s*0\.(?:2[2-9]|[3-9]\d?)\s*\);/,
    "dark-mode .eo-visible-scrollbar thumb must define high-contrast light-on-dark color for both .dark and [data-theme=\"dark\"]",
  );
  assert.match(
    indexCss,
    /\.dark\s+\.eo-visible-scrollbar::-webkit-scrollbar-thumb:hover,\s*\[data-theme="dark"\]\s+\.eo-visible-scrollbar::-webkit-scrollbar-thumb:hover\s*\{[^}]*background:\s*rgba\(\s*255,\s*255,\s*255,\s*0\.(?:3[4-9]|[4-9]\d?)\s*\);/,
    "dark-mode .eo-visible-scrollbar thumb hover must define higher contrast for both .dark and [data-theme=\"dark\"]",
  );
});
