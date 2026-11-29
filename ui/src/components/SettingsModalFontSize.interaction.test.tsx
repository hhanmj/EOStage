import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import React from "react";
import { cleanup, fireEvent, render } from "@/test-utils/render-harness";
import {
  SHELL_FONT_SIZE_STORAGE_KEY,
  SettingsModal,
  restoreGlobalFontSizeFromStorage,
} from "./SettingsModal";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale } from "@/i18n";

test.afterEach(() => {
  cleanup();
  window.localStorage.removeItem(SHELL_FONT_SIZE_STORAGE_KEY);
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
  setCurrentLocale("zh-CN");
});

test("SettingsModal font size numeric input commits on blur and enter, and reverts invalid values", () => {
  let changedSize: number | null = null;
  const view = render(
    <I18nProvider>
      <SettingsModal
        open={true}
        onClose={() => {}}
        initialCategory="appearance"
        fontSize={14}
        onFontSizeChange={(px) => {
          changedSize = px;
        }}
      />
    </I18nProvider>,
  );

  const input = view.getByRole("spinbutton", { name: "字号" }) as HTMLInputElement;
  assert.equal(input.value, "14");

  // 1. 合法值失焦生效
  fireEvent.change(input, { target: { value: "18" } });
  assert.equal(input.value, "18");
  fireEvent.blur(input);
  assert.equal(changedSize, 18);
  assert.equal(input.value, "18");

  // 2. 合法值回车生效
  fireEvent.change(input, { target: { value: "22" } });
  fireEvent.keyDown(input, { key: "Enter" });
  assert.equal(changedSize, 22);
  assert.equal(input.value, "22");

  // 3. 超上限非法值失焦回退 (25 > 22 -> 回退为 14)
  fireEvent.change(input, { target: { value: "25" } });
  fireEvent.blur(input);
  assert.equal(input.value, "14");

  // 4. 低下限非法值失焦回退 (11 < 12 -> 回退为 14)
  fireEvent.change(input, { target: { value: "11" } });
  fireEvent.blur(input);
  assert.equal(input.value, "14");

  // 5. 非数字非法值回退
  fireEvent.change(input, { target: { value: "abc" } });
  fireEvent.blur(input);
  assert.equal(input.value, "14");
});

test("SettingsModal font size presets (小/标准/大/特大) apply immediate global scale and persist across reload", () => {
  function StatefulHarness() {
    const [size, setSize] = React.useState(14);
    return (
      <div className="sp-modern">
        <I18nProvider>
          <SettingsModal
            open={true}
            onClose={() => {}}
            initialCategory="appearance"
            fontSize={size}
            onFontSizeChange={setSize}
          />
        </I18nProvider>
      </div>
    );
  }

  const view = render(<StatefulHarness />);
  const root = document.documentElement;
  const spModern = document.querySelector(".sp-modern") as HTMLElement;

  fireEvent.click(view.getByRole("button", { name: "特大" }));
  assert.equal(root.style.getPropertyValue("--sp-font-size"), "16px");
  assert.equal(root.style.getPropertyValue("--sp-font-scale"), "1.1429");
  assert.equal(spModern.style.getPropertyValue("--sp-font-scale"), "1.1429");
  assert.equal(window.localStorage.getItem(SHELL_FONT_SIZE_STORAGE_KEY), "16");

  fireEvent.click(view.getByRole("button", { name: "小" }));
  assert.equal(root.style.getPropertyValue("--sp-font-size"), "13px");
  assert.equal(root.style.getPropertyValue("--sp-font-scale"), "0.9286");
  assert.equal(window.localStorage.getItem(SHELL_FONT_SIZE_STORAGE_KEY), "13");

  // Simulate reload restoration from localStorage
  root.style.removeProperty("--sp-font-size");
  root.style.removeProperty("--sp-font-scale");
  const restored = restoreGlobalFontSizeFromStorage();
  assert.equal(restored, 13);
  assert.equal(root.style.getPropertyValue("--sp-font-size"), "13px");
  assert.equal(root.style.getPropertyValue("--sp-font-scale"), "0.9286");
});

test("SettingsModal removes select-none container block and hides native number spin arrows cleanly", () => {
  const view = render(
    <I18nProvider>
      <SettingsModal open={true} onClose={() => {}} initialCategory="appearance" fontSize={14} onFontSizeChange={() => {}} />
    </I18nProvider>,
  );
  const rootPanel = view.getByTestId("appearance-merged-settings").closest("[role='dialog']") ?? view.container.firstElementChild;
  assert.ok(rootPanel);
  assert.ok(!rootPanel.className.includes("select-none"), "设置页面文本应允许选中复制");
  const input = view.getByRole("spinbutton", { name: "字号" }) as HTMLInputElement;
  assert.ok(input.className.includes("text-center"));
  const indexCssPath = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../index.css");
  const cssText = readFileSync(indexCssPath, "utf8");
  assert.ok(cssText.includes(".eo-settings-stepper input[type=\"number\"]::-webkit-inner-spin-button"));
  assert.ok(cssText.includes("appearance: textfield"));
});

test("SettingsModal keeps secondary row headings normal weight and prevents flex-wrap line drops in English at 15px", () => {
  const view = render(
    <I18nProvider>
      <SettingsModal open={true} onClose={() => {}} initialCategory="appearance" fontSize={15} onFontSizeChange={() => {}} />
    </I18nProvider>,
  );

  fireEvent.click(view.getByRole("button", { name: "English" }));

  const appearanceRoot = view.getByTestId("appearance-merged-settings");
  const headings = Array.from(appearanceRoot.querySelectorAll("h4"));
  assert.ok(headings.length >= 8, `应至少包含 8 个二级设置标题，实际 ${headings.length}`);
  for (const h4 of headings) {
    assert.ok(h4.className.includes("font-normal"), `二级设置标题应恢复为 font-normal: ${h4.textContent}`);
    assert.ok(!h4.className.includes("font-semibold"), `二级设置标题不应加粗为 font-semibold: ${h4.textContent}`);
  }

  for (const headingText of ["Theme", "Language", "Font size"]) {
    const h4 = headings.find((el) => el.textContent?.trim() === headingText);
    assert.ok(Boolean(h4), `应找到英文二级标题 ${headingText}`);
    const leftColumn = h4?.parentElement;
    const rowSplit = leftColumn?.parentElement;
    const rightControls = rowSplit?.children.item(1);
    assert.ok(Boolean(leftColumn && rowSplit && rightControls), `${headingText} 行 DOM 结构完整`);
    assert.ok(!rowSplit!.className.includes("flex-wrap"), `${headingText} 行外层不应使用 flex-wrap 把右侧控件挤换行`);
    assert.ok(leftColumn!.className.includes("flex-1") && leftColumn!.className.includes("min-w-0"), `${headingText} 左侧文案区应含 flex-1 与 min-w-0`);
    assert.ok(rightControls!.className.includes("shrink-0"), `${headingText} 右侧控件组应含 shrink-0`);
  }

  const testDir = path.dirname(fileURLToPath(import.meta.url));
  const indexCssPath = path.resolve(testDir, "../index.css");
  const cssText = readFileSync(indexCssPath, "utf8");
  const pillMatch = cssText.match(/^\.eo-segmented-pill\s*\{[\s\S]*?\}/m);
  assert.ok(Boolean(pillMatch && pillMatch[0].includes("white-space: nowrap;")), ".eo-segmented-pill 应包含 white-space: nowrap;");
  const stepperMatch = cssText.match(/^\.eo-settings-stepper\s*\{[\s\S]*?\}/m);
  assert.ok(Boolean(stepperMatch && stepperMatch[0].includes("width: 108px;")), ".eo-settings-stepper 宽度应收紧为 108px");

  const componentPaths = [
    path.resolve(testDir, "./settings/TransferEngineSettingsSection.tsx"),
    path.resolve(testDir, "../shell/components/settings/NetworkProxySettingsTab.tsx"),
    path.resolve(testDir, "../shell/components/settings/StorageSettingsTab.tsx"),
  ];
  for (const filePath of componentPaths) {
    const source = readFileSync(filePath, "utf8");
    const h4Tags = source.match(/<h4\b[^>]*>/g) ?? [];
    assert.ok(h4Tags.length > 0, `${path.basename(filePath)} 应包含 <h4 标签`);
    for (const tag of h4Tags) {
      assert.ok(tag.includes("font-normal"), `${path.basename(filePath)} 中 ${tag} 应使用 font-normal`);
      assert.ok(!tag.includes("font-semibold"), `${path.basename(filePath)} 中 ${tag} 不应使用 font-semibold`);
    }
  }
});
