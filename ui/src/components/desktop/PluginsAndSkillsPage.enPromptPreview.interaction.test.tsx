/**
 * PluginsAndSkillsPage.enPromptPreview.interaction.test.tsx
 * Regression suite for Item 156 P1-4: in en/ja the skill prompt preview must not
 * leak the Chinese overviewZh placeholder while the lazy SKILL.md payload is
 * still loading. Kept in its own test file/process so the payload chunk is
 * guaranteed cold when the inspector opens.
 */

import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { render, cleanup, fireEvent } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { PluginsAndSkillsPage } from "./PluginsAndSkillsPage";
import { I18nProvider, LOCALE_STORAGE_KEY } from "@/i18n";
import {
  BUILTIN_SKILLS,
  getHydratedBuiltinSkillPrompt,
} from "@/lib/agentSkills";

if (typeof globalThis.localStorage === "undefined" && typeof window !== "undefined") {
  (globalThis as any).localStorage = window.localStorage;
}

test.afterEach(() => {
  cleanup();
  if (typeof localStorage !== "undefined") {
    localStorage.clear();
  }
});

test("PluginsAndSkillsPage - en 界面在 SKILL.md 水合前不泄漏中文占位提示词", async () => {
  const skillId = "s1-precise-orbit";
  const placeholder = BUILTIN_SKILLS.find((entry) => entry.id === skillId)?.prompt ?? "";
  assert.ok(placeholder.length > 0, `missing placeholder for ${skillId}`);
  assert.equal(
    getHydratedBuiltinSkillPrompt(skillId),
    undefined,
    "cold process must not have hydrated the skill yet"
  );
  localStorage.setItem(LOCALE_STORAGE_KEY, "en");

  const { getByTestId } = render(
    <I18nProvider>
      <PluginsAndSkillsPage />
    </I18nProvider>
  );

  fireEvent.click(getByTestId(`inspect-skill-btn-${skillId}`));
  const preview = getByTestId(`prompt-content-${skillId}`);
  assert.ok(
    !preview.textContent?.includes(placeholder),
    "en prompt preview must not show the Chinese overviewZh placeholder before hydration"
  );
  assert.equal(preview.textContent, "Loading SKILL.md on demand…");

  await waitFor(
    () => {
      assert.ok(
        getByTestId(`prompt-content-${skillId}`).textContent?.includes("AUX_POEORB"),
        "en prompt preview should switch to the hydrated SKILL.md"
      );
    },
    { timeout: 10000 }
  );
});