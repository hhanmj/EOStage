/**
 * agentSkillCapsuleSend.interaction.test.tsx
 * Regression suite for Item 156 (real-GUI check 03): a message sent through the
 * real DesktopAgentWorkbench.handleSendMessage path is trimmed before it reaches
 * the backend, stripping SKILL.md's trailing newline. The sent user bubble must
 * still fold that trimmed SKILL.md block into a skill capsule instead of showing
 * the raw prompt text.
 */

import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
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
import type {
  AgentChannelView,
  AgentStreamEvent,
} from "@/lib/generated/v3-contracts";
import {
  getHydratedBuiltinSkillPrompt,
  hydrateBuiltinSkillPrompt,
} from "@/lib/agentSkills";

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

function installBridge(options: {
  onSend: (text: string) => void;
  streamEvents: () => AgentStreamEvent[];
}) {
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
        session_id: "sess-skill-send",
        title: "技能胶囊发送测试",
        created_at: "2026-11-11T00:00:00Z",
        updated_at: "2026-11-11T00:00:00Z",
        run_ids: [],
      },
    ],
    sessionNew: async () => "sess-skill-send",
    streamPoll: async (_sid: string, cursor: number) => {
      const events = options.streamEvents();
      return cursor >= events.length ? { events: [], cursor } : { events, cursor: events.length };
    },
    runsList: async () => [
      {
        run_id: "run-skill",
        session_id: "sess-skill-send",
        status: "completed",
        started_at: "2026-11-11T00:00:01Z",
        ended_at: "2026-11-11T00:00:02Z",
      },
    ],
    send: async (_sid: string, text: string) => {
      options.onSend(text);
      return "run-skill";
    },
    permissionModeGet: async () => ({
      effective: "confirm_changes",
      session_override: null,
      global_default: "confirm_changes",
    }),
  } as unknown as DesktopAgentBridge;
  registerTestDesktopShellBridge({ ...base, agent });
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  if (typeof localStorage !== "undefined") {
    localStorage.clear();
  }
});

test("真实 handleSendMessage 裁切后发送的用户气泡仍将内置 SKILL.md 折叠为胶囊", async () => {
  const skillId = "s1-tops-burst";
  const marker = "Burst-Level";
  const userText = "请处理 2025 年 7 月的 TOPS 突发检索";

  // Make sure the hydrated expectation is deterministic within this file: force
  // the SKILL.md payload to load and prove it carries a trailing newline that the
  // send path strips.
  const hydrated = await hydrateBuiltinSkillPrompt(skillId);
  assert.ok(hydrated && hydrated.includes(marker), "fixture SKILL.md missing marker");
  assert.ok(hydrated.endsWith("\n"), "SKILL.md payload should end with a newline");

  const sentTexts: string[] = [];
  let streamEvents: AgentStreamEvent[] = [];
  installBridge({
    onSend: (text) => {
      sentTexts.push(text);
      // Backend echoes the trimmed user message as history.
      streamEvents = [
        {
          seq: 1,
          ts: "2026-11-11T00:00:01Z",
          kind: "message",
          payload: { run_id: "run-skill", role: "user", text, context: null },
        },
      ];
    },
    streamEvents: () => streamEvents,
  });

  const view = render(<DesktopAgentWorkbench openSessionId="sess-skill-send" />);

  const input = (await waitFor(() =>
    view.getByRole("textbox", { name: "科学需求输入框" })
  )) as HTMLTextAreaElement;
  await waitFor(() =>
    assert.equal(view.getByRole("button", { name: "模型" }).textContent, "deepseek-reasoner")
  );

  // Pick the built-in skill through the composer picker.
  fireEvent.click(view.getByRole("button", { name: "附加范围或文件" }));
  fireEvent.click(view.getByText("工作流"));
  fireEvent.click(view.getByTestId(`skill-picker-item-${skillId}`));
  await waitFor(() =>
    assert.ok(
      view.getByTestId(`composer-skill-chip-${skillId}`),
      "skill capsule should be visible in the composer after picking"
    )
  );

  // Add user text and send through the real handleSendMessage path.
  fireEvent.change(input, { target: { value: userText } });
  await waitFor(() =>
    assert.equal(
      (view.getByTestId("agent-send-btn") as HTMLButtonElement).disabled,
      false,
      "send button should be enabled after typing"
    )
  );
  fireEvent.click(view.getByTestId("agent-send-btn"));

  await waitFor(() => assert.equal(sentTexts.length, 1));
  const sentText = sentTexts[0];
  // The send path trims the draft: no trailing newline survives, yet the
  // hydrated SKILL.md body is intact.
  assert.equal(sentText.endsWith("\n"), false, "send path must trim the trailing newline");
  assert.equal(sentText, `${userText}\n\n${hydrated.trim()}`);
  assert.equal(
    getHydratedBuiltinSkillPrompt(skillId),
    hydrated,
    "registry must keep exposing the full SKILL.md prompt"
  );

  // The echoed user bubble (trimmed wire text) must fold into a capsule.
  const bubble = await waitFor(() => view.getByTestId("eo-user-bubble"), {
    timeout: 10000,
  });
  await waitFor(() => {
    assert.ok(
      bubble.querySelector('[data-token-kind="skill"]'),
      `user bubble should fold the trimmed SKILL.md into a skill capsule, got: ${
        bubble.textContent?.slice(0, 160)
      }`
    );
  });
  assert.ok(bubble.textContent?.includes(userText), "clean user text must stay visible");
  assert.equal(
    bubble.textContent?.includes(marker),
    false,
    "raw SKILL.md text must not leak into the sent user bubble"
  );
  await waitFor(() => assert.equal(input.value, ""), { timeout: 10000 });
});