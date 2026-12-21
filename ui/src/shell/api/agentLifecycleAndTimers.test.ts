import test from "node:test";
import assert from "node:assert/strict";
import { classifyStreamEvents } from "./agentStreamLogic.ts";
import type { AgentStreamEvent } from "../../lib/generated/v3-contracts.ts";

test("classifyStreamEvents: conclusion 强制钳制同 run 未闭合 thinking 与 tool_round", () => {
  const events: AgentStreamEvent[] = [
    {
      seq: 1,
      kind: "thinking",
      payload: {
        run_id: "run-1",
        step_index: 0,
        status: "thinking",
        text: "正在分析 Sentinel-1 轨道",
        started_at_ms: 1_000,
      },
    },
    {
      seq: 2,
      kind: "tool_round",
      payload: {
        run_id: "run-1",
        call_id: "call-1",
        tool_id: "search_scenes",
        status: "running",
      },
    },
    {
      seq: 3,
      kind: "conclusion",
      payload: {
        run_id: "run-1",
        text: "已完成检索并整理结果。",
        claims: [],
      },
    },
  ];

  const items = classifyStreamEvents(events);
  const thinking = items.find((it) => it.kind === "thinking");
  const group = items.find((it) => it.kind === "tool_group");

  assert.ok(thinking && thinking.kind === "thinking");
  assert.equal(thinking.status, "done");
  assert.ok(group && group.kind === "tool_group");
  assert.equal(group.status, "done");
  assert.equal(group.rounds[0]?.status, "done");
});

test("classifyStreamEvents: error(cancelled) 将未闭合 thinking 收敛为 done、tool_round 收敛为 cancelled", () => {
  const events: AgentStreamEvent[] = [
    {
      seq: 1,
      kind: "thinking",
      payload: {
        run_id: "run-cancel",
        step_index: 2,
        status: "thinking",
        text: "思考中",
        started_at_ms: 2_000,
      },
    },
    {
      seq: 2,
      kind: "tool_round",
      payload: {
        run_id: "run-cancel",
        call_id: "call-orbit",
        tool_id: "copernicus_pod_orbit",
        status: "running",
      },
    },
    {
      seq: 3,
      kind: "error",
      payload: {
        run_id: "run-cancel",
        code: "cancelled",
        status: "cancelled",
      },
    },
  ];

  const items = classifyStreamEvents(events);
  const thinking = items.find((it) => it.kind === "thinking");
  const group = items.find((it) => it.kind === "tool_group");

  assert.ok(thinking && thinking.kind === "thinking");
  assert.equal(thinking.status, "done");
  assert.equal(thinking.step_index, 2);
  assert.ok(group && group.kind === "tool_group");
  assert.equal(group.status, "cancelled");
  assert.equal(group.rounds[0]?.status, "cancelled");
  assert.equal(group.rounds[0]?.summary_zh, "工具执行已取消");
});

test("classifyStreamEvents: error(非 cancelled) 与 stop_all 均强制收口未闭合事件", () => {
  const events: AgentStreamEvent[] = [
    {
      seq: 1,
      kind: "tool_round",
      payload: {
        run_id: "run-err",
        call_id: "call-err",
        tool_id: "web_fetch",
        status: "running",
      },
    },
    {
      seq: 2,
      kind: "error",
      payload: {
        run_id: "run-err",
        code: "semantic_idle_timeout",
        status: "failed",
      },
    },
    {
      seq: 3,
      kind: "thinking",
      payload: {
        run_id: "run-stop",
        step_index: 0,
        status: "thinking",
        text: "待全局停止",
      },
    },
    {
      seq: 4,
      kind: "tool_round",
      payload: {
        run_id: "run-stop",
        call_id: "call-stop",
        tool_id: "search_scenes",
        status: "running",
      },
    },
    {
      seq: 5,
      kind: "stop_all",
      payload: {
        cancelled_runs: ["run-stop"],
        failed_runs: [],
        cancelled_tasks: [],
        failed_tasks: [],
      },
    },
  ];

  const items = classifyStreamEvents(events);
  const errGroup = items.find((it) => it.kind === "tool_group" && it.run_id === "run-err");
  const stopThinking = items.find((it) => it.kind === "thinking" && it.run_id === "run-stop");
  const stopGroup = items.find((it) => it.kind === "tool_group" && it.run_id === "run-stop");

  assert.ok(errGroup && errGroup.kind === "tool_group");
  assert.equal(errGroup.status, "interrupted");
  assert.equal(errGroup.rounds[0]?.status, "interrupted");

  assert.ok(stopThinking && stopThinking.kind === "thinking");
  assert.equal(stopThinking.status, "done");

  assert.ok(stopGroup && stopGroup.kind === "tool_group");
  assert.equal(stopGroup.status, "cancelled");
  assert.equal(stopGroup.rounds[0]?.status, "cancelled");
});

test("classifyStreamEvents: 外部 settledRunIds 强制钳制悬空运行态，且不影响仍在运行的 run", () => {
  const events: AgentStreamEvent[] = [
    {
      seq: 1,
      kind: "thinking",
      payload: {
        run_id: "run-settled",
        step_index: 0,
        status: "thinking",
        text: "无终态事件的旧悬空思考",
      },
    },
    {
      seq: 2,
      kind: "tool_round",
      payload: {
        run_id: "run-settled",
        call_id: "call-settled",
        tool_id: "search_scenes",
        status: "running",
      },
    },
    {
      seq: 3,
      kind: "thinking",
      payload: {
        run_id: "run-live",
        step_index: 0,
        status: "thinking",
        text: "仍在运行的思考",
      },
    },
    {
      seq: 4,
      kind: "tool_round",
      payload: {
        run_id: "run-live",
        call_id: "call-live",
        tool_id: "search_scenes",
        status: "running",
      },
    },
  ];

  const items = classifyStreamEvents(events, {
    settledRunIds: new Set(["run-settled"]),
  });

  const settledThinking = items.find((it) => it.kind === "thinking" && it.run_id === "run-settled");
  const settledGroup = items.find((it) => it.kind === "tool_group" && it.run_id === "run-settled");
  const liveThinking = items.find((it) => it.kind === "thinking" && it.run_id === "run-live");
  const liveGroup = items.find((it) => it.kind === "tool_group" && it.run_id === "run-live");

  assert.ok(settledThinking && settledThinking.kind === "thinking");
  assert.equal(settledThinking.status, "done");
  assert.ok(settledGroup && settledGroup.kind === "tool_group");
  assert.equal(settledGroup.status, "interrupted");
  assert.equal(settledGroup.rounds[0]?.status, "interrupted");

  assert.ok(liveThinking && liveThinking.kind === "thinking");
  assert.equal(liveThinking.status, "thinking");
  assert.ok(liveGroup && liveGroup.kind === "tool_group");
  assert.equal(liveGroup.status, "running");
});
