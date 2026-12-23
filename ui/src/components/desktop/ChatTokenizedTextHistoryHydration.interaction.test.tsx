/**
 * ChatTokenizedTextHistoryHydration.interaction.test.tsx
 * Regression suite for Item 156 P2-NEW-2: a chat history bubble that was saved
 * with the full SKILL.md text must fold into a skill capsule even when the lazy
 * payload chunk has not been loaded yet in this session.
 */

import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { render, cleanup } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { ChatTokenizedText } from "./agent/ChatTokenizedText";
import { GEOSCIENCE_SKILL_PAYLOADS } from "@/lib/geoscienceSkillsPayloads";
import {
  getHydratedBuiltinSkillPrompt,
  hydrateAllBuiltinSkillPrompts,
} from "@/lib/agentSkills";

test.afterEach(() => {
  cleanup();
});

test("ChatTokenizedText - 历史消息中的未水合内置技能按需水合并折叠为胶囊", async () => {
  const skillId = "s1-precise-orbit";
  const skillMd = GEOSCIENCE_SKILL_PAYLOADS[skillId].skillMd;
  assert.ok(skillMd.includes("AUX_POEORB"), "fixture SKILL.md marker missing");
  assert.equal(
    getHydratedBuiltinSkillPrompt(skillId),
    undefined,
    "fresh test process must start without hydrated SKILL.md prompts"
  );

  const messageText = `帮我匹配 2025 年 7 月的精密轨道\n\n${skillMd}`;
  const { container } = render(<ChatTokenizedText text={messageText} />);

  // Before hydration the registry is empty: no capsule, raw SKILL.md is visible.
  assert.equal(container.querySelector('[data-token-kind="skill"]'), null);
  assert.ok(container.textContent?.includes("AUX_POEORB"));

  await waitFor(
    () => {
      const chip = container.querySelector('[data-token-kind="skill"]');
      assert.ok(chip, "history bubble should fold into a skill capsule once hydrated");
    },
    { timeout: 10000 }
  );

  assert.ok(getHydratedBuiltinSkillPrompt(skillId)?.includes("AUX_POEORB"));
  assert.ok(container.textContent?.includes("帮我匹配 2025 年 7 月的精密轨道"));
  assert.ok(
    !container.textContent?.includes("AUX_POEORB"),
    "raw SKILL.md text must be replaced by the skill capsule"
  );
});

test("ChatTokenizedText - 普通消息不触发技能水合且按纯文本渲染", async () => {
  cleanup();
  // Re-render from a hydrated-free state is not required here: plain text must
  // simply never produce a skill capsule.
  const { container } = render(<ChatTokenizedText text={"普通对话：检查 NDVI 中值合成"} />);
  assert.equal(container.querySelector('[data-token-kind="skill"]'), null);
  assert.ok(container.textContent?.includes("普通对话"));
  await hydrateAllBuiltinSkillPrompts();
});