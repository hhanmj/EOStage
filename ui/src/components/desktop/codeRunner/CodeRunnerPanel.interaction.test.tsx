import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { CodeRunnerPanel } from "./CodeRunnerPanel";
import { emitLocalCodeRunnerEvent, setCodeRunnerInvokerForTest } from "../../../lib/codeRunnerClient";
import type { CodeRunnerFixContext, ExecutableScriptArtifact, ScriptRevisionSnapshot } from "../../../shell/api/codeRunnerTypes";

function makeArtifact(): ExecutableScriptArtifact {
  return {
    schema_version: 1,
    script_id: "scr_test001",
    title: "NDVI Anomaly",
    session_id: "sess_1",
    target: { kind: "cloud_gee", language: "python", project_id: "demo-proj", bbox: [121.0, 31.0, 122.0, 32.0], scale_m: 20 },
    script_rel_path: "scripts/gee/ndvi_anomaly.py",
    current_version: 2,
    parameters: [
      { key: "CLOUD_MAX", label: "CLOUD_MAX", value_type: "integer", value: 15, default_value: 15, unit: "%", min: 0, max: 100, bind_mode: "inline_const" },
    ],
    zone_r_inputs: [],
    zone_w_output: { workspace_id: "ws_1", output_rel_dir: "outputs/code_runs/scr_test001", expected_layers: [] },
    timeout_sec: 90,
    created_at_utc: "2026-12-27T00:00:00Z",
    updated_at_utc: "2026-12-27T00:00:00Z",
  };
}

const REVISIONS: ScriptRevisionSnapshot[] = [
  { version: 1, source: "agent_generated", script_sha256: "aaa", byte_len: 40, line_count: 3, parameters_snapshot: [], created_at_utc: "2026-12-27T00:00:00Z" },
  { version: 2, parent_version: 1, source: "user_edited", script_sha256: "bbb", byte_len: 50, line_count: 4, parameters_snapshot: [], created_at_utc: "2026-12-27T00:05:00Z" },
];

const INITIAL_CODE = "# @param CLOUD_MAX = 15\nCLOUD_MAX = 15\nimport ee\nprint(CLOUD_MAX)";

test.afterEach(() => {
  cleanup();
  setCodeRunnerInvokerForTest(null);
});

test("editing triggers dirty state, Tab indents 4 spaces, and Run button enforces B4 contrast classes", () => {
  const view = render(<CodeRunnerPanel workspaceId="ws_1" artifact={makeArtifact()} initialCode={INITIAL_CODE} revisions={REVISIONS} />);
  const runBtn = view.getByTestId("code-runner-run-btn");
  assert.ok(runBtn.className.includes("bg-sp-accent-fill"));
  assert.ok(runBtn.className.includes("text-sp-accent-ink"));
  assert.equal(view.getByTestId("code-runner-panel").getAttribute("data-dirty"), "false");

  const ta = view.getByTestId("lite-code-editor-textarea") as HTMLTextAreaElement;
  ta.setSelectionRange(0, 0);
  fireEvent.keyDown(ta, { key: "Tab" });
  assert.equal(ta.value.startsWith("    # @param"), true);
  assert.equal(view.getByTestId("code-runner-panel").getAttribute("data-dirty"), "true");
  assert.ok(view.getByTestId("code-runner-dirty-dot"));

  // Shift+Tab unindents
  ta.setSelectionRange(0, 0);
  fireEvent.keyDown(ta, { key: "Tab", shiftKey: true });
  assert.equal(ta.value.startsWith("# @param"), true);
});

test("Cmd+Enter executes script, supports cancel mid-run, and collapses logs with map refresh on success", async () => {
  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
  setCodeRunnerInvokerForTest(async <T,>(cmd: string, args?: Record<string, unknown>) => {
    calls.push({ cmd, args });
    if (cmd === "code_runner_inspect_script") return { findings: [], blocked_reasons: [], approval_id: "apr_1" } as T;
    if (cmd === "code_runner_execute") return { run_id: "run_42", version: 3 } as T;
    if (cmd === "code_runner_cancel") return { cancelled: true } as T;
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  let navigatedToMap = false;
  const view = render(
    <CodeRunnerPanel workspaceId="ws_1" artifact={makeArtifact()} initialCode={INITIAL_CODE} revisions={REVISIONS} onNavigateToMap={() => { navigatedToMap = true; }} />,
  );

  const ta = view.getByTestId("lite-code-editor-textarea");
  fireEvent.keyDown(ta, { key: "Enter", metaKey: true });

  await waitFor(() => {
    assert.ok(view.getByTestId("code-runner-cancel-btn"));
  });
  fireEvent.click(view.getByTestId("code-runner-cancel-btn"));
  await waitFor(() => {
    assert.ok(calls.some((c) => c.cmd === "code_runner_cancel" && c.args?.runId === "run_42"));
  });

  act(() => {
    emitLocalCodeRunnerEvent("code_runner:log_chunk", { run_id: "run_42", script_id: "scr_test001", stream: "stdout", seq: 1, text: "done\n", truncated: false });
    emitLocalCodeRunnerEvent("code_runner:artifact_updated", { run_id: "run_42", script_id: "scr_test001", source_kind: "gee_cloud", layer_records: [{ id: "gee-cloud:scr_test001:tile" }], files: [{ rel_path: "outputs/ndvi.png" }], lineage_entry_id: "lin_1" });
    emitLocalCodeRunnerEvent("code_runner:status", { run_id: "run_42", script_id: "scr_test001", version: 3, status: "succeeded", exit_code: 0, duration_ms: 1200 });
  });

  await waitFor(() => {
    assert.equal(view.queryByTestId("code-runner-log-body"), null);
    assert.ok(view.getByTestId("code-runner-artifact-strip"));
  });
  fireEvent.click(view.getByTestId("code-runner-goto-map-btn"));
  assert.equal(navigatedToMap, true);
});

test("failure auto-expands alert log, jumps to error line, and redacts secrets when sending to Agent", async () => {
  setCodeRunnerInvokerForTest(async <T,>(cmd: string) => {
    if (cmd === "code_runner_inspect_script") return { findings: [], blocked_reasons: [], approval_id: "apr_2" } as T;
    if (cmd === "code_runner_execute") return { run_id: "run_err", version: 2 } as T;
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  let capturedFix: CodeRunnerFixContext | null = null;
  const view = render(
    <CodeRunnerPanel workspaceId="ws_1" artifact={makeArtifact()} initialCode={INITIAL_CODE} revisions={REVISIONS} onSendErrorToAgent={(ctx) => { capturedFix = ctx; }} />,
  );

  fireEvent.click(view.getByTestId("code-runner-run-btn"));
  await waitFor(() => { assert.ok(view.getByTestId("code-runner-cancel-btn")); });

  act(() => {
    emitLocalCodeRunnerEvent("code_runner:log_chunk", {
      run_id: "run_err", script_id: "scr_test001", stream: "stderr", seq: 1,
      text: 'Traceback (most recent call last):\n  File "ndvi_anomaly.py", line 3, in <module>\nEEException: failed with ya29.invalid_expired_token_abc\n',
      truncated: false,
    });
    emitLocalCodeRunnerEvent("code_runner:status", {
      run_id: "run_err", script_id: "scr_test001", version: 2, status: "failed", exit_code: 1, duration_ms: 450,
      error_summary: "EEException: failed with ya29.invalid_expired_token_abc",
    });
  });

  await waitFor(() => {
    const logBody = view.getByTestId("code-runner-log-body");
    assert.equal(logBody.getAttribute("role"), "alert");
    assert.ok(view.getByTestId("code-runner-jump-line-btn"));
  });

  fireEvent.click(view.getByTestId("code-runner-jump-line-btn"));
  assert.equal(view.getByTestId("lite-code-editor").getAttribute("data-focused-line"), "3");

  fireEvent.click(view.getByTestId("code-runner-fix-agent-btn"));
  assert.ok(capturedFix);
  const fix = capturedFix as CodeRunnerFixContext;
  assert.equal(fix.errorLine, 3);
  assert.equal(fix.stderrExcerpt.includes("ya29."), false);
  assert.equal(fix.errorSummary.includes("ya29."), false);
});

test("version switcher opens diff view and rollback creates a new version", async () => {
  let rolledBackTo: number | null = null;
  setCodeRunnerInvokerForTest(async <T,>(cmd: string, args?: Record<string, unknown>) => {
    if (cmd === "code_runner_get_version_diff") {
      return {
        added: 1, removed: 1,
        hunks: [{ old_start: 1, old_count: 1, new_start: 1, new_count: 1, lines: [
          { kind: "removed", old_line: 1, text: "CLOUD_MAX = 20" },
          { kind: "added", new_line: 1, text: "CLOUD_MAX = 15" },
        ] }],
      } as T;
    }
    if (cmd === "code_runner_rollback") {
      rolledBackTo = Number(args?.targetVersion);
      return { new_version: 3, code: "# @param CLOUD_MAX = 20\nCLOUD_MAX = 20" } as T;
    }
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  const view = render(<CodeRunnerPanel workspaceId="ws_1" artifact={makeArtifact()} initialCode={INITIAL_CODE} revisions={REVISIONS} />);
  fireEvent.click(view.getByTestId("code-runner-version-btn"));
  assert.ok(view.getByTestId("code-runner-version-menu"));

  fireEvent.click(view.getByTestId("code-runner-diff-btn"));
  await waitFor(() => {
    assert.ok(view.getByTestId("lite-code-editor-diff"));
    assert.ok(view.getByTestId("code-runner-diff-rollback-btn"));
  });

  fireEvent.click(view.getByTestId("code-runner-diff-rollback-btn"));
  await waitFor(() => {
    assert.equal(rolledBackTo, 1);
    assert.ok(view.getByTestId("code-runner-version-btn").textContent?.includes("v3"));
  });
});
