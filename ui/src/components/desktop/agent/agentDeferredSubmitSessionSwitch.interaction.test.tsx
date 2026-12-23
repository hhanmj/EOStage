/**
 * agentDeferredSubmitSessionSwitch.interaction.test.tsx
 * Regression suite for PR #146 review thread PRRT_kwDOV-KneM7HzSA0: a submit
 * deferred until a built-in SKILL.md hydrates must be scoped to the session it
 * was requested in, so switching conversations never auto-submits the
 * destination draft.
 */

import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { render, cleanup, fireEvent } from "../../../test-utils/render-harness";
import { act, waitFor } from "@testing-library/react";
import { AgentComposer } from "../AgentComposer";
import { GEOSCIENCE_SKILL_PAYLOADS } from "@/lib/geoscienceSkillsPayloads";
import { BUILTIN_SKILLS, getHydratedBuiltinSkillPrompt } from "@/lib/agentSkills";

if (typeof globalThis.localStorage === "undefined" && typeof window !== "undefined") {
  (globalThis as any).localStorage = window.localStorage;
}

const mockChannelReadiness = { ready: true, disabled: false, reason_zh: "" };

function placeholderPrompt(skillId: string): string {
  const skill = BUILTIN_SKILLS.find((entry) => entry.id === skillId);
  assert.ok(skill, `missing builtin skill ${skillId}`);
  return skill.prompt;
}

async function waitForHydratedSkill(skillId: string): Promise<string> {
  let hydrated = "";
  await waitFor(
    () => {
      const prompt = getHydratedBuiltinSkillPrompt(skillId) ?? "";
      assert.ok(prompt.length > 0, `${skillId} should hydrate its SKILL.md`);
      hydrated = prompt;
    },
    { timeout: 10000 }
  );
  return hydrated;
}

async function settle(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 30));
  });
}

test.afterEach(() => {
  cleanup();
  if (typeof localStorage !== "undefined") {
    localStorage.clear();
  }
});

test("AgentComposer - 技能水合期间切换会话会取消挂起的提交，不发送目标会话草稿", async () => {
  const skillId = "s1-precise-orbit";
  const placeholder = placeholderPrompt(skillId);
  assert.equal(
    getHydratedBuiltinSkillPrompt(skillId),
    undefined,
    "cold process must not have hydrated the skill yet"
  );

  const submitted: Array<{ sessionId: string | null; text: string }> = [];
  const control = {
    setState: (_next: { sessionId: string | null; text: string }) => {},
  };

  function Harness() {
    const [state, setState] = useState<{ sessionId: string | null; text: string }>({
      sessionId: "sess-a",
      text: "",
    });
    control.setState = setState;
    return (
      <AgentComposer
        value={state.text}
        onInputChange={(v) => setState((prev) => ({ ...prev, text: v }))}
        onSubmit={() => submitted.push({ sessionId: state.sessionId, text: state.text })}
        channelReadiness={mockChannelReadiness}
        channels={[]}
        sessionId={state.sessionId}
        permissionView={null}
        permissionStatus="ready"
        onPermissionSelect={() => {}}
        onPermissionSetGlobal={() => {}}
      />
    );
  }

  const { getByRole, getByTestId, getByText } = render(<Harness />);

  // Pick a built-in skill that still has to hydrate, then press Enter to defer.
  fireEvent.click(getByRole("button", { name: /附加/ }));
  fireEvent.click(getByText("工作流"));
  fireEvent.click(getByTestId(`skill-picker-item-${skillId}`));
  const textarea = document.querySelector("textarea") as HTMLTextAreaElement;
  fireEvent.keyDown(textarea, { key: "Enter" });
  assert.equal(submitted.length, 0, "submit must be held while the payload loads");

  // Switch to another conversation with its own skill-free draft before hydration ends.
  act(() => {
    control.setState({ sessionId: "sess-b", text: "目标会话尚未提交的草稿" });
  });

  const hydrated = await waitForHydratedSkill(skillId);
  assert.ok(hydrated.includes("AUX_POEORB"));
  await settle();

  assert.equal(
    submitted.length,
    0,
    `destination session draft must never be auto-submitted: ${JSON.stringify(submitted)}`
  );

  // Switching back to the originating session must not replay the cancelled submit.
  act(() => {
    control.setState({ sessionId: "sess-a", text: placeholder });
  });
  await settle();
  assert.equal(submitted.length, 0, "a cancelled deferred submit must stay cancelled");
});

test("AgentComposer - 同一会话内水合完成后仍会自动提交挂起的发送", async () => {
  const skillId = "eo-workbench-concept";
  const placeholder = placeholderPrompt(skillId);
  const expectedMd = GEOSCIENCE_SKILL_PAYLOADS[skillId].skillMd;
  assert.equal(
    getHydratedBuiltinSkillPrompt(skillId),
    undefined,
    "cold process must not have hydrated the skill yet"
  );

  const submitted: Array<{ sessionId: string | null; text: string }> = [];
  function Wrapper() {
    const [text, setText] = useState("");
    return (
      <AgentComposer
        value={text}
        onInputChange={setText}
        onSubmit={() => submitted.push({ sessionId: "sess-same", text })}
        channelReadiness={mockChannelReadiness}
        channels={[]}
        sessionId="sess-same"
        permissionView={null}
        permissionStatus="ready"
        onPermissionSelect={() => {}}
        onPermissionSetGlobal={() => {}}
      />
    );
  }

  const { getByRole, getByTestId, getByText } = render(<Wrapper />);

  fireEvent.click(getByRole("button", { name: /附加/ }));
  fireEvent.click(getByText("工作流"));
  fireEvent.click(getByTestId(`skill-picker-item-${skillId}`));
  const textarea = document.querySelector("textarea") as HTMLTextAreaElement;
  fireEvent.keyDown(textarea, { key: "Enter" });

  await waitFor(() => assert.equal(submitted.length, 1), { timeout: 10000 });
  assert.equal(submitted[0].sessionId, "sess-same");
  assert.ok(
    submitted[0].text.includes(expectedMd.trim().slice(0, 40)),
    "deferred submit should send the hydrated SKILL.md"
  );
  assert.ok(!submitted[0].text.includes(placeholder));
});