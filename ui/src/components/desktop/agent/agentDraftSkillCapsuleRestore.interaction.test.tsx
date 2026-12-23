/**
 * agentDraftSkillCapsuleRestore.interaction.test.tsx
 * Regression suite for Item 156 check 06: a composer draft restored from
 * localStorage after a restart already contains the full SKILL.md text while the
 * lazy payload chunk is cold again. The composer must hydrate on demand so the
 * restored draft folds back into its skill capsule instead of showing raw
 * SKILL.md in the textarea.
 */

import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, render } from "../../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../../test-utils/workbenchDesktopBridge";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import type { AgentChannelView } from "@/lib/generated/v3-contracts";
import { GEOSCIENCE_SKILL_PAYLOADS } from "@/lib/geoscienceSkillsPayloads";
import { getHydratedBuiltinSkillPrompt } from "@/lib/agentSkills";

if (typeof window !== "undefined") {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
  if (typeof window.requestAnimationFrame === "undefined") {
    window.requestAnimationFrame = (fn) => setTimeout(() => fn(Date.now()), 16) as any;
  }
  if (typeof window.cancelAnimationFrame === "undefined") {
    window.cancelAnimationFrame = (id) => clearTimeout(id as any);
  }
}

const scopedSource = (url: string) =>
  `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;

const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (
      url.endsWith("/DesktopAgentWorkbench.tsx") ||
      url.endsWith("/WorkbenchMap.tsx")
    ) {
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(scopedSource(url), {
          loader: url.endsWith(".ts") ? "ts" : "tsx",
          format: "esm",
          jsx: "automatic",
        }).code,
      };
    }
    return nextLoad(url, context);
  },
});

const { DesktopAgentWorkbench } = await import("../DesktopAgentWorkbench");
hooks.deregister();

const SESSION_DRAFTS_STORAGE_KEY = "eostage.agent.sessionDrafts.v1";

if (typeof globalThis.localStorage === "undefined" && typeof window !== "undefined") {
  (globalThis as any).localStorage = window.localStorage;
}

const channel: AgentChannelView = {
  id: "main",
  protocol: "chat_completions",
  base_url: "https://example.invalid/v1",
  model: "deepseek-reasoner",
  reasoning_mode: "default",
  models: [
    {
      id: "deepseek-reasoner",
      name: "DeepSeek R1",
      context_window: 65536,
      input_types: ["text"],
      reasoning_levels: [],
    },
  ],
  key_ready: true,
  is_default: true,
};

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  if (typeof localStorage !== "undefined") {
    localStorage.clear();
  }
});

test("重启后从 localStorage 恢复的技能草稿重新水合并折叠为胶囊", async () => {
  const skillId = "s1-precise-orbit";
  const sessionId = "sess-draft-restore";
  const skillMd = GEOSCIENCE_SKILL_PAYLOADS[skillId].skillMd;
  assert.ok(skillMd.includes("AUX_POEORB"), "fixture SKILL.md marker missing");
  assert.equal(
    getHydratedBuiltinSkillPrompt(skillId),
    undefined,
    "cold process must not have hydrated the skill yet"
  );

  // Simulate the draft that survived a restart: full untrimmed SKILL.md block.
  const draftText = `帮我匹配 2025 年 7 月的精密轨道\n\n${skillMd}`;
  localStorage.setItem(
    SESSION_DRAFTS_STORAGE_KEY,
    JSON.stringify({ [sessionId]: draftText })
  );

  const base = createWorkbenchTestDesktopShellBridge();
  const agent = {
    channelsGet: async () => [channel],
    channelsModels: async () => ["deepseek-reasoner"],
    channelsProbeDraft: async () => ({
      result: { ok: true, code: null, status: null, model_count: 1 },
      models: ["deepseek-reasoner"],
    }),
    channelsSave: async () => [channel],
    sessionsList: async () => [
      {
        session_id: sessionId,
        title: "技能草稿恢复测试",
        created_at: "2026-11-11T00:00:00Z",
        updated_at: "2026-11-11T00:00:00Z",
        run_ids: [],
      },
    ],
    streamPoll: async () => ({ events: [], cursor: 0 }),
    runsList: async () => [],
    permissionModeGet: async () => ({
      effective: "confirm_changes",
      session_override: null,
      global_default: "confirm_changes",
    }),
  } as unknown as DesktopAgentBridge;
  registerTestDesktopShellBridge({ ...base, agent });

  const view = render(<DesktopAgentWorkbench openSessionId={sessionId} />);
  const input = (await waitFor(() =>
    view.getByRole("textbox", { name: "科学需求输入框" })
  )) as HTMLTextAreaElement;

  // The restored draft must hydrate on demand and fold back into its capsule.
  await waitFor(
    () => {
      assert.ok(
        view.getByTestId(`composer-skill-chip-${skillId}`),
        "restored draft should fold the SKILL.md block into a skill capsule"
      );
    },
    { timeout: 10000 }
  );
  assert.equal(
    input.value,
    "帮我匹配 2025 年 7 月的精密轨道",
    "textarea must show clean user text, not raw SKILL.md"
  );
  assert.ok(
    getHydratedBuiltinSkillPrompt(skillId)?.includes("AUX_POEORB"),
    "hydration must populate the built-in SKILL.md registry"
  );
  const stored = JSON.parse(localStorage.getItem(SESSION_DRAFTS_STORAGE_KEY) ?? "{}");
  assert.equal(
    stored[sessionId],
    draftText,
    "restored draft itself must stay intact in storage until the user edits or sends it"
  );
});