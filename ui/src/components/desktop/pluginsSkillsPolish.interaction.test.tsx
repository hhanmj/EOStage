/**
 * pluginsSkillsPolish.interaction.test.tsx
 * Regression tests for Plugins & Skills workbench toolbar consolidation,
 * symmetric 2x2 plugin card grid, secondary add buttons, single copy SKILL.md
 * action in the Skill Detail Modal, and widened references/ tree with
 * middle-ellipsis filename truncation preserving .md extensions.
 */

import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { render, cleanup, fireEvent } from "../../test-utils/render-harness";
import {
  PluginsAndSkillsPage,
  MARKETPLACE_PLUGIN_SUITES,
  getResponsiveSkillCardSpanClass,
} from "./PluginsAndSkillsPage";
import {
  splitFilenameMiddle,
  formatFilenameMiddleEllipsis,
} from "@/lib/filenameTruncate";
import { saveCustomSkills, SKILLS_STORAGE_KEY } from "@/lib/agentSkills";

if (
  typeof globalThis.localStorage === "undefined" &&
  typeof window !== "undefined"
) {
  (globalThis as any).localStorage = window.localStorage;
}

test.afterEach(() => {
  cleanup();
  if (typeof localStorage !== "undefined") {
    localStorage.clear();
  }
});

test("Plugins & Skills toolbar consolidates import/export menu and removes duplicate refresh/import entries", async () => {
  const fetchRegistryOverride = async () => ({
    ok: true,
    source_url: "https://example.invalid/registry.json",
    updated_at: "2026-12-01T00:00:00Z",
    blocked_count: 0,
    entries: [],
  });

  const view = render(
    <PluginsAndSkillsPage
      initialTab="skills"
      fetchRegistryOverride={fetchRegistryOverride}
    />,
  );

  // Only one refresh button exists on the entire page (duplicate load-hub-skills-btn removed).
  assert.ok(view.queryByTestId("load-hub-skills-btn") === null);
  assert.equal(
    view.container.querySelectorAll('[data-testid="sync-plugin-registry-btn"]').length,
    1,
  );

  // Plugin section header no longer renders a duplicate import bundle button.
  const pluginsPanel = view.getByTestId("plugins-panel");
  assert.ok(
    pluginsPanel.querySelector('[data-testid="import-plugin-bundle-btn"]') === null,
  );

  // Menu is collapsed by default and uses neutral focus-visible ring tokens.
  const trigger = view.getByTestId("skills-import-export-menu-btn");
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.ok(trigger.className.includes("outline-none"));
  assert.ok(trigger.className.includes("focus-visible:ring-1"));
  assert.ok(trigger.className.includes("focus-visible:ring-sp-text-secondary"));
  const createBtn = view.getByTestId("create-skill-btn");
  assert.ok(createBtn.className.includes("outline-none"));
  assert.ok(createBtn.className.includes("focus-visible:ring-1"));
  const syncBtn = view.getByTestId("sync-plugin-registry-btn");
  assert.ok(syncBtn.className.includes("outline-none"));
  assert.ok(syncBtn.className.includes("focus-visible:ring-1"));
  assert.ok(view.queryByTestId("skills-import-export-menu") === null);

  // Opening dropdown reveals import & export actions cleanly in one place.
  fireEvent.click(trigger);
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  const menu = view.getByTestId("skills-import-export-menu");
  assert.equal(menu.getAttribute("role"), "menu");
  assert.ok(view.getByTestId("add-skill-by-url-btn"));
  assert.ok(view.getByTestId("import-skills-btn"));
  assert.ok(view.getByTestId("btn-import-skill-folder"));
  assert.ok(view.getByTestId("import-plugin-bundle-btn"));
  assert.ok(view.getByTestId("export-skills-btn"));

  // Escape closes menu and restores focus to trigger.
  fireEvent.keyDown(window, { key: "Escape" });
  assert.ok(view.queryByTestId("skills-import-export-menu") === null);
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.ok(document.activeElement === trigger);

  // Re-open and verify outside click closes the menu.
  fireEvent.click(trigger);
  assert.ok(view.getByTestId("skills-import-export-menu"));
  fireEvent.mouseDown(pluginsPanel);
  assert.ok(view.queryByTestId("skills-import-export-menu") === null);
});

test("4 plugin cards render in a 2x2 symmetric grid with Secondary outlined add buttons", () => {
  localStorage.clear();
  const view = render(<PluginsAndSkillsPage initialTab="skills" />);

  const grid = view.getByTestId("plugins-unified-grid");
  assert.ok(grid.className.includes("grid-cols-1"));
  assert.ok(grid.className.includes("md:grid-cols-2"));
  assert.equal(grid.className.includes("sp-grid-cards-md"), false);

  const skillsGrid = view.getByTestId("skills-builtin-grid");
  assert.ok(skillsGrid.className.includes("xl:grid-cols-12"));
  assert.equal(skillsGrid.className.includes("sp-grid-cards-md"), false);

  // Verify zero orphan rows on xl (12-col) and md (2-col) for all category counts
  const parseSpan = (cls: string, prefix: string) => {
    const match = cls.match(new RegExp(`${prefix}:col-span-(\\d+)`));
    return match ? Number(match[1]) : 0;
  };
  for (const count of [40, 13, 9, 14, 4, 5, 6, 7, 10, 2, 3]) {
    let xlSum = 0;
    let mdSum = 0;
    for (let i = 0; i < count; i += 1) {
      const cls = getResponsiveSkillCardSpanClass(i, count);
      const xl = parseSpan(cls, "xl");
      const md = parseSpan(cls, "md");
      assert.ok(xl > 0 && xl <= 6, `count=${count} i=${i} invalid xl span ${xl}`);
      xlSum += xl;
      mdSum += md;
      if (xlSum % 12 !== 0 && i < count - 1) {
        assert.ok(xlSum % 12 < 12, `count=${count} row wrap overflow`);
      }
    }
    assert.equal(xlSum % 12, 0, `count=${count} leaves orphan xl row (sum=${xlSum})`);
    assert.equal(mdSum % 2, 0, `count=${count} leaves orphan md row (sum=${mdSum})`);
  }

  assert.equal(MARKETPLACE_PLUGIN_SUITES.length, 4);
  for (const suite of MARKETPLACE_PLUGIN_SUITES) {
    const card = view.getByTestId(`browse-plugin-card-${suite.id}`);
    const titleHeading = card.querySelector("h3");
    assert.ok(titleHeading !== null);
    const titleRow = titleHeading!.parentElement?.parentElement;
    assert.ok(titleRow !== null);
    assert.ok(titleRow!.className.includes("flex-nowrap"));
    assert.ok(titleRow!.className.includes("items-start"));
    const pkgIcon = titleRow!.querySelector("svg");
    assert.ok(pkgIcon !== null);
    assert.ok((pkgIcon!.getAttribute("class") || "").includes("shrink-0"));
    assert.ok((pkgIcon!.getAttribute("class") || "").includes("mt-0.5"));

    const addBtn = view.getByTestId(`browse-install-plugin-btn-${suite.id}`);
    assert.ok(
      addBtn.className.includes("border-sp-line") &&
        addBtn.className.includes("bg-sp-surface") &&
        addBtn.className.includes("text-sp-text"),
      `Expected secondary outlined classes on ${suite.id}, got "${addBtn.className}"`,
    );
    assert.equal(
      addBtn.className.includes("bg-sp-text"),
      false,
      `Plugin card button for ${suite.id} must not use solid primary bg-sp-text`,
    );
  }
});

test("Skill detail modal overview renders only one Copy SKILL.md button", () => {
  localStorage.removeItem(SKILLS_STORAGE_KEY);
  const view = render(<PluginsAndSkillsPage initialTab="skills" />);

  fireEvent.click(view.getByTestId("inspect-skill-btn-remote-sensing-analysis"));
  const inspector = view.getByTestId("skill-package-inspector");
  assert.ok(inspector);

  // Only the header copy button should be present in overview mode.
  assert.ok(view.getByTestId("inspector-copy-skill-btn"));
  const copyButtons = Array.from(inspector.querySelectorAll("button")).filter((btn) => {
    const text = (btn.textContent || "").trim();
    return text === "复制 SKILL.md" || text === "复制";
  });
  assert.equal(
    copyButtons.length,
    1,
    `Expected exactly 1 copy button in overview mode, found ${copyButtons.length}: ${JSON.stringify(copyButtons.map((b) => b.textContent))}`,
  );
  assert.ok(copyButtons[0] === view.getByTestId("inspector-copy-skill-btn"));
});

test("Skill detail modal widens references tree and preserves .md extension via middle truncation", () => {
  localStorage.removeItem(SKILLS_STORAGE_KEY);
  const longEngRef = "references/card-12-publication-cartography-standards.md";
  const longCjkRef = "references/超高精度滑坡形变干涉测量操作规程说明文档.md";

  saveCustomSkills([
    {
      id: "custom-long-refs-skill",
      name: "长文件名参考文档测试技能",
      description: "验证文件树加宽与保留 .md 扩展名的中间截断",
      prompt: "# Test\nVerify reference tree layout.",
      author: "User",
      isBuiltin: false,
      discipline: "custom",
      files: [
        { path: "SKILL.md", kind: "skill", sizeBytes: 40 },
        { path: longEngRef, kind: "reference", sizeBytes: 120 },
        { path: longCjkRef, kind: "reference", sizeBytes: 120 },
      ],
      bundledFileContents: {
        [longEngRef]: "# English ref",
        [longCjkRef]: "# 中文参考文档",
      },
    },
  ]);

  const view = render(<PluginsAndSkillsPage initialTab="skills" />);
  fireEvent.click(view.getByTestId("inspect-skill-btn-custom-long-refs-skill"));

  // File tree column widened from 210px to 268px.
  const fileTree = view.getByTestId("inspector-file-tree");
  const gridParent = fileTree.parentElement;
  assert.ok(gridParent !== null);
  assert.ok(gridParent!.className.includes("md:grid-cols-[268px_minmax(0,1fr)]"));

  for (const relPath of [longEngRef, longCjkRef]) {
    const fileBtn = view.getByTestId(`inspector-file-${relPath}`);
    const baseName = relPath.slice("references/".length);
    assert.equal(fileBtn.getAttribute("title"), relPath);
    assert.equal(fileBtn.getAttribute("aria-label"), baseName);
    assert.equal(fileBtn.textContent, baseName);

    const tailSpan = fileBtn.querySelector('[data-filename-tail="true"]');
    assert.ok(tailSpan !== null, `Expected pinned tail span for ${relPath}`);
    assert.ok(
      (tailSpan!.textContent || "").endsWith(".md"),
      `Expected pinned tail to end with .md for ${relPath}, got "${tailSpan!.textContent}"`,
    );
    assert.ok(tailSpan!.className.includes("shrink-0"));
    assert.ok(tailSpan!.className.includes("whitespace-nowrap"));
    assert.ok(tailSpan!.parentElement?.className.includes("gap-0"));
  }

  // Also verify helper outputs directly for English and Chinese boundaries.
  const [eHead, eTail] = splitFilenameMiddle(
    "card-12-publication-cartography-standards.md",
  );
  assert.equal(eHead + eTail, "card-12-publication-cartography-standards.md");
  assert.ok(eTail.endsWith(".md"));

  const cjkFormatted = formatFilenameMiddleEllipsis(
    "超高精度滑坡形变干涉测量操作规程说明文档.md",
    22,
  );
  assert.ok(cjkFormatted.includes("\u2026"));
  assert.ok(cjkFormatted.endsWith(".md"));
});
