import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { AgentComposer } from "../AgentComposer";
import { ChatTokenizedText } from "./ChatTokenizedText";
import {
  EXPERT_MENTION_NAMES,
  matchExpertMention,
  tokenizeChatEntities,
} from "./chatEntityTokens";
import { resolveAgentToolDisplayName } from "../../../shell/api/agentLogic";
import { resolveToolSemanticMeta } from "./agentToolSemantics";

test.afterEach(() => {
  cleanup();
});

test("expert mention tokenizer: @专家名 is kind expert, @dataset stays dataset", () => {
  const sample = "@地图制图专家 请参考 @Sentinel-1 与 #四川省，发给 me@example.com";
  const segs = tokenizeChatEntities(sample);
  assert.equal(segs.map((s) => s.value).join(""), sample);
  assert.ok(segs.some((s) => s.kind === "expert" && s.value === "@地图制图专家"));
  assert.ok(segs.some((s) => s.kind === "dataset" && s.value === "@Sentinel-1"));
  assert.ok(segs.some((s) => s.kind === "aoi" && s.value === "#四川省"));
  // An email address stays plain text: no @token is cut out of `me@example.com`.
  assert.ok(segs.some((s) => s.kind === "text" && s.value.includes("me@example.com")));
  assert.ok(!segs.some((s) => s.kind !== "text" && s.value.includes("example")));
  assert.equal(matchExpertMention("@地图制图专家"), "地图制图专家");
  assert.equal(matchExpertMention("@Sentinel-1"), null);
  assert.equal(EXPERT_MENTION_NAMES.length, 5);
});

test("@ picker lists experts first, filters by name, inserts @专家名 into the composer", () => {
  let draft = "";
  function Harness() {
    const [val, setVal] = React.useState("");
    draft = val;
    return (
      <AgentComposer
        value={val}
        onInputChange={setVal}
        onSubmit={() => {}}
        channelReadiness={{ ready: true, disabled: false, reason_zh: "" }}
        channels={[]}
        sessionId="sess-expert"
        permissionView={null}
        permissionStatus="ready"
        onPermissionSelect={() => {}}
        onPermissionSetGlobal={() => {}}
      />
    );
  }
  const view = render(<Harness />);
  const input = view.getByRole("textbox");
  fireEvent.change(input, { target: { value: "请 @" } });
  const picker = view.getByTestId("agent-dataset-mention-picker");
  assert.ok(picker);
  const expertButton = view.getByTestId("mention-expert-地图制图专家");
  assert.ok(expertButton);
  // Experts are listed before data sources.
  const buttons = Array.from(picker.querySelectorAll("button[data-testid^='mention-']"));
  assert.ok(buttons[0]?.getAttribute("data-testid")?.startsWith("mention-expert-"));
  // Filter by expert name and pick it.
  fireEvent.change(input, { target: { value: "请 @制图" } });
  fireEvent.click(view.getByTestId("mention-expert-地图制图专家"));
  assert.ok(draft.includes("@地图制图专家 "));
});

test("ChatTokenizedText renders an expert chip for @专家名", () => {
  const view = render(<ChatTokenizedText text="@遥感与云计算专家 请评估方案" />);
  const chip = view.container.querySelector('[data-token-kind="expert"]');
  assert.ok(chip);
  assert.equal(chip!.textContent, "@遥感与云计算专家");
  assert.equal(view.container.textContent, "@遥感与云计算专家 请评估方案");
});

test("delegate_expert has a localized display name and a tool semantic entry", () => {
  assert.equal(resolveAgentToolDisplayName("delegate_expert"), "委派专家子任务");
  const meta = resolveToolSemanticMeta("delegate_expert");
  assert.equal(meta.category, "system");
  assert.ok(meta.defaultBriefZh.includes("专家"));
});