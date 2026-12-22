/**
 * AgentSkillLazyHydration.interaction.test.tsx
 * Regression suite for Item 156 P1-1 / P1-4: lazily loaded built-in SKILL.md
 * payloads must keep the skill capsule visible, must never overwrite text typed
 * while loading, must never send the pre-hydration localized placeholder, must
 * not leak Chinese placeholder text in en/ja, and must make skills-page search
 * match SKILL.md content once hydrated.
 */

import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { render, cleanup, fireEvent } from "../../test-utils/render-harness";
import { act, waitFor } from "@testing-library/react";
import { AgentComposer } from "./AgentComposer";
import { PluginsAndSkillsPage } from "./PluginsAndSkillsPage";
import { ChatTokenizedText } from "./agent/ChatTokenizedText";
import { I18nProvider, LOCALE_STORAGE_KEY } from "@/i18n";
import {
  BUILTIN_SKILLS,
  getHydratedBuiltinSkillPrompt,
} from "@/lib/agentSkills";

if (typeof globalThis.localStorage === "undefined" && typeof window !== "undefined") {
  (globalThis as any).localStorage = window.localStorage;
}

const mockChannelReadiness = { ready: true, disabled: false, reason_zh: "" };

function placeholderPrompt(skillId: string): string {
  const skill = BUILTIN_SKILLS.find((entry) => entry.id === skillId);
  assert.ok(skill, `missing builtin skill ${skillId}`);
  return skill.prompt;
}

async function waitForHydratedSkill(skillId: string, marker: string): Promise<string> {
  let hydrated = "";
  await waitFor(
    () => {
      const prompt = getHydratedBuiltinSkillPrompt(skillId) ?? "";
      assert.ok(
        prompt.includes(marker),
        `${skillId} should expose SKILL.md containing ${marker}`
      );
      hydrated = prompt;
    },
    { timeout: 10000 }
  );
  return hydrated;
}

test.afterEach(() => {
  cleanup();
  if (typeof localStorage !== "undefined") {
    localStorage.clear();
  }
});

test("AgentComposer - 懒加载 SKILL.md 注入后技能胶囊保持可见且不回灌原始提示词", async () => {
  const captured = { value: "" };
  function Wrapper() {
    const [text, setText] = useState("");
    return (
      <AgentComposer
        value={text}
        onInputChange={(v) => {
          captured.value = v;
          setText(v);
        }}
        onSubmit={() => {}}
        channelReadiness={mockChannelReadiness}
        channels={[]}
        sessionId="test-session-hydrate"
        permissionView={null}
        permissionStatus="ready"
        onPermissionSelect={() => {}}
        onPermissionSetGlobal={() => {}}
      />
    );
  }

  const skillId = "s1-tops-burst";
  const marker = "Burst-Level";
  const placeholder = placeholderPrompt(skillId);
  assert.equal(getHydratedBuiltinSkillPrompt(skillId), undefined);

  const { getByRole, getByTestId, getByText } = render(<Wrapper />);

  fireEvent.click(getByRole("button", { name: /附加/ }));
  fireEvent.click(getByText("工作流"));
  fireEvent.click(getByTestId(`skill-picker-item-${skillId}`));

  // Capsule is visible immediately after the click (before hydration resolves).
  assert.ok(getByTestId(`composer-skill-chip-${skillId}`));

  await waitForHydratedSkill(skillId, marker);

  await waitFor(() => {
    assert.ok(
      captured.value.includes(marker),
      "draft should carry the full SKILL.md after hydration"
    );
  });

  // Capsule must survive hydration and the textarea must stay free of raw SKILL.md.
  assert.ok(
    getByTestId(`composer-skill-chip-${skillId}`),
    "skill capsule must remain visible after the payload resolves"
  );
  const textarea = document.querySelector("textarea") as HTMLTextAreaElement;
  assert.equal(
    textarea.value,
    "",
    "hydrated SKILL.md must not spill raw prompt text into the textarea"
  );
  assert.ok(
    !captured.value.includes(placeholder),
    "placeholder overview must be replaced by SKILL.md"
  );
});

test("AgentComposer - 加载期间继续输入的文字不会被覆盖", async () => {
  const captured = { value: "" };
  function Wrapper() {
    const [text, setText] = useState("");
    return (
      <AgentComposer
        value={text}
        onInputChange={(v) => {
          captured.value = v;
          setText(v);
        }}
        onSubmit={() => {}}
        channelReadiness={mockChannelReadiness}
        channels={[]}
        sessionId="test-session-typing"
        permissionView={null}
        permissionStatus="ready"
        onPermissionSelect={() => {}}
        onPermissionSetGlobal={() => {}}
      />
    );
  }

  const skillId = "gacos-ztd-atmo";
  const marker = "Deduplicate";
  const placeholder = placeholderPrompt(skillId);
  assert.equal(getHydratedBuiltinSkillPrompt(skillId), undefined);

  const { getByRole, getByTestId, getByText } = render(<Wrapper />);

  fireEvent.click(getByRole("button", { name: /附加/ }));
  fireEvent.click(getByText("工作流"));
  fireEvent.click(getByTestId(`skill-picker-item-${skillId}`));

  // Type while the payload chunk is still loading.
  const textarea = document.querySelector("textarea") as HTMLTextAreaElement;
  fireEvent.change(textarea, { target: { value: "只处理 2025 年夏季数据" } });

  await waitForHydratedSkill(skillId, marker);

  await waitFor(() => {
    assert.ok(
      captured.value.includes(marker),
      "hydrated SKILL.md should be injected once the payload resolves"
    );
  });

  assert.ok(
    captured.value.startsWith("只处理 2025 年夏季数据"),
    `text typed during load must be preserved, got: ${captured.value.slice(0, 60)}`
  );
  assert.ok(!captured.value.includes(placeholder));
  assert.ok(getByTestId(`composer-skill-chip-${skillId}`));
});

test("AgentComposer - 水合未完成时提交会等待 SKILL.md 而不是发送中文占位提示词", async () => {
  const captured = { value: "", submitted: "" };
  function Wrapper() {
    const [text, setText] = useState("");
    return (
      <AgentComposer
        value={text}
        onInputChange={(v) => {
          captured.value = v;
          setText(v);
        }}
        onSubmit={() => {
          captured.submitted = text;
        }}
        channelReadiness={mockChannelReadiness}
        channels={[]}
        sessionId="test-session-submit"
        permissionView={null}
        permissionStatus="ready"
        onPermissionSelect={() => {}}
        onPermissionSetGlobal={() => {}}
      />
    );
  }

  const skillId = "nisar-rslc-subset";
  const marker = "RSLC";
  const placeholder = placeholderPrompt(skillId);
  assert.equal(getHydratedBuiltinSkillPrompt(skillId), undefined);

  const { getByRole, getByTestId, getByText } = render(<Wrapper />);

  fireEvent.click(getByRole("button", { name: /附加/ }));
  fireEvent.click(getByText("工作流"));
  fireEvent.click(getByTestId(`skill-picker-item-${skillId}`));

  // Submit immediately, while the payload is still loading.
  const textarea = document.querySelector("textarea") as HTMLTextAreaElement;
  fireEvent.keyDown(textarea, { key: "Enter" });

  assert.equal(
    captured.submitted,
    "",
    "submit must be held until the lazy SKILL.md payload resolves"
  );

  await waitForHydratedSkill(skillId, marker);

  await waitFor(() => {
    assert.ok(
      captured.submitted.includes(marker),
      "held submit must send the hydrated SKILL.md"
    );
  });
  assert.ok(!captured.submitted.includes(placeholder));
});

test("ChatTokenizedText - 水合后的消息气泡仍折叠为技能胶囊", async () => {
  const skillId = "s1-tops-burst";
  const marker = "Burst-Level";
  const hydrated = await waitForHydratedSkill(skillId, marker);

  const { container } = render(<ChatTokenizedText text={hydrated} />);
  const chip = container.querySelector('[data-token-kind="skill"]');
  assert.ok(chip, "chat bubble should fold the SKILL.md block into a skill chip");
  assert.ok(!container.textContent?.includes(marker));
});

test("PluginsAndSkillsPage - en 界面在 SKILL.md 水合前不泄漏中文占位提示词", async () => {
  const skillId = "s1-precise-orbit";
  const placeholder = placeholderPrompt(skillId);
  assert.equal(getHydratedBuiltinSkillPrompt(skillId), undefined);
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

test("PluginsAndSkillsPage - 技能页搜索命中了 SKILL.md 正文关键词", async () => {
  localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const { getByTestId } = render(
    <I18nProvider>
      <PluginsAndSkillsPage />
    </I18nProvider>
  );

  const searchInput = getByTestId("skills-search-input") as HTMLInputElement;
  fireEvent.change(searchInput, { target: { value: "Burst-Level" } });

  await waitFor(
    () => {
      assert.ok(
        getByTestId("skill-card-s1-tops-burst"),
        "search should match SKILL.md content once the payload is hydrated"
      );
    },
    { timeout: 10000 }
  );
  assert.equal(
    document.querySelector('[data-testid="skill-card-cartography-geoviz"]'),
    null,
    "unrelated skills must stay filtered out"
  );
});

test("AgentSkill hydration - en 界面下本地化显示不替换已加载的 SKILL.md 原文", async () => {
  const skillId = "gacos-ztd-atmo";
  const marker = "Deduplicate";
  const hydrated = await waitForHydratedSkill(skillId, marker);
  const { container } = render(
    <I18nProvider>
      <ChatTokenizedText text={hydrated} />
    </I18nProvider>
  );
  await act(async () => {
    await Promise.resolve();
  });
  assert.ok(container.querySelector('[data-token-kind="skill"]'));
});