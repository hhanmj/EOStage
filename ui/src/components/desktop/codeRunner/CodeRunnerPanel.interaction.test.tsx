import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { CodeRunnerPanel } from "./CodeRunnerPanel";
import { emitLocalCodeRunnerEvent, setCodeRunnerInvokerForTest } from "../../../lib/codeRunnerClient";
import type { CodeRunnerFixContext, ExecutableScriptArtifact, ScriptRevisionSnapshot } from "../../../shell/api/codeRunnerTypes";

function makeArtifact(overrides: Partial<ExecutableScriptArtifact> = {}): ExecutableScriptArtifact {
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
    ...overrides,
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

test("clearing integer param input and typing 20 preserves next line, and manual code edits reconcile before run", async () => {
  let executedParams: unknown = null;
  setCodeRunnerInvokerForTest(async <T,>(cmd: string, args?: Record<string, unknown>) => {
    if (cmd === "code_runner_inspect_script") return { findings: [], blocked_reasons: [], approval_id: "apr_p" } as T;
    if (cmd === "code_runner_execute") {
      executedParams = args?.parameters;
      return { run_id: "run_p", version: 3 } as T;
    }
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  const view = render(<CodeRunnerPanel workspaceId="ws_1" artifact={makeArtifact()} initialCode={INITIAL_CODE} revisions={REVISIONS} />);
  const input = view.getByTestId("code-runner-param-CLOUD_MAX") as HTMLInputElement;
  const ta = view.getByTestId("lite-code-editor-textarea") as HTMLTextAreaElement;

  fireEvent.change(input, { target: { value: "" } });
  assert.equal(input.value, "");
  assert.ok(ta.value.includes("import ee"));

  fireEvent.change(input, { target: { value: "20" } });
  assert.equal(ta.value, "# @param CLOUD_MAX = 20\nCLOUD_MAX = 20\nimport ee\nprint(CLOUD_MAX)");

  // Manual code edit overrides stale param value before execute
  fireEvent.change(ta, { target: { value: "# @param CLOUD_MAX = 20\nCLOUD_MAX = 42\nimport ee\nprint(CLOUD_MAX)" } });
  fireEvent.click(view.getByTestId("code-runner-run-btn"));
  await waitFor(() => { assert.ok(executedParams); });
  const paramsArr = executedParams as Array<{ key: string; value: unknown }>;
  assert.equal(paramsArr[0]?.value, 42);
});

test("Cmd+Enter executes script, supports cancel mid-run, and collapses logs with null-safe artifact refresh on success", async () => {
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
    // Intentionally omit files & layer_records to verify null-safety
    emitLocalCodeRunnerEvent("code_runner:artifact_updated", { run_id: "run_42", script_id: "scr_test001", source_kind: "gee_cloud", lineage_entry_id: "lin_1" });
    emitLocalCodeRunnerEvent("code_runner:status", { run_id: "run_42", script_id: "scr_test001", version: 3, status: "succeeded", exit_code: 0, duration_ms: 1200 });
  });

  await waitFor(() => {
    assert.equal(view.queryByTestId("code-runner-log-body"), null);
    assert.ok(view.getByTestId("code-runner-artifact-strip"));
  });
  fireEvent.click(view.getByTestId("code-runner-goto-map-btn"));
  assert.equal(navigatedToMap, true);
});

test("switching artifact.script_id mid-run unlocks editor immediately and ignores stale run events", async () => {
  setCodeRunnerInvokerForTest(async <T,>(cmd: string) => {
    if (cmd === "code_runner_inspect_script") return { findings: [], blocked_reasons: [], approval_id: "apr_s" } as T;
    if (cmd === "code_runner_execute") return { run_id: "run_old", version: 2 } as T;
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  const view = render(<CodeRunnerPanel workspaceId="ws_1" artifact={makeArtifact()} initialCode={INITIAL_CODE} revisions={REVISIONS} />);
  fireEvent.click(view.getByTestId("code-runner-run-btn"));
  await waitFor(() => {
    assert.equal(view.getByTestId("code-runner-panel").getAttribute("data-run-phase"), "running");
    assert.equal((view.getByTestId("lite-code-editor-textarea") as HTMLTextAreaElement).readOnly, true);
  });

  const nextArtifact = makeArtifact({
    script_id: "scr_test002",
    script_rel_path: "scripts/openeo/water_mask.py",
    target: { kind: "cloud_openeo", backend_url: "https://openeo.example" },
    parameters: [],
  });
  view.rerender(<CodeRunnerPanel workspaceId="ws_1" artifact={nextArtifact} initialCode={"print('new')"} revisions={[]} />);

  await waitFor(() => {
    assert.equal(view.getByTestId("code-runner-panel").getAttribute("data-run-phase"), "idle");
    assert.equal((view.getByTestId("lite-code-editor-textarea") as HTMLTextAreaElement).readOnly, false);
    assert.ok(view.getByTestId("code-runner-target-badge").textContent?.includes("openEO"));
  });

  // Late status from old run must not re-lock or mark failed
  act(() => {
    emitLocalCodeRunnerEvent("code_runner:status", { run_id: "run_old", script_id: "scr_test002", version: 2, status: "failed", exit_code: 1 });
  });
  assert.equal(view.getByTestId("code-runner-panel").getAttribute("data-run-phase"), "idle");
});

test("static inspection block surfaces ERROR finding line and populates unifiedDiff in Agent fix context", async () => {
  setCodeRunnerInvokerForTest(async <T,>(cmd: string) => {
    if (cmd === "code_runner_inspect_script") {
      return {
        findings: [{ severity: "ERROR", line: 4, message: "Disallowed os.system call" }],
        blocked_reasons: ["Static safety check blocked execution"],
      } as T;
    }
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  let capturedFix: CodeRunnerFixContext | null = null;
  const view = render(
    <CodeRunnerPanel workspaceId="ws_1" artifact={makeArtifact()} initialCode={INITIAL_CODE} revisions={REVISIONS} onSendErrorToAgent={(ctx) => { capturedFix = ctx; }} />,
  );

  const ta = view.getByTestId("lite-code-editor-textarea") as HTMLTextAreaElement;
  fireEvent.change(ta, { target: { value: `${INITIAL_CODE}\nimport os` } });
  fireEvent.click(view.getByTestId("code-runner-run-btn"));

  await waitFor(() => {
    assert.ok(view.getByTestId("code-runner-jump-line-btn"));
    assert.equal(view.getByTestId("code-runner-log-body").getAttribute("role"), "alert");
  });

  fireEvent.click(view.getByTestId("code-runner-fix-agent-btn"));
  assert.ok(capturedFix);
  const fix = capturedFix as CodeRunnerFixContext;
  assert.equal(fix.errorLine, 4);
  assert.ok(fix.unifiedDiff.includes("+L5: import os"));
  assert.ok(fix.codeSnippetAroundError.includes("4: print(CLOUD_MAX)"));
});

test("version switcher uses fromVersion/toVersion, localizes sources, and handles current version click without self-diff", async () => {
  let diffArgs: Record<string, unknown> | undefined;
  let rolledBackTo: number | null = null;
  setCodeRunnerInvokerForTest(async <T,>(cmd: string, args?: Record<string, unknown>) => {
    if (cmd === "code_runner_get_version_diff") {
      diffArgs = args;
      return {
        added_lines: 1, removed_lines: 1,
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
  const menu = view.getByTestId("code-runner-version-menu");
  assert.equal(menu.textContent?.includes("agent_generated"), false);

  // Clicking current version v2 closes menu without calling diff IPC
  const items = menu.querySelectorAll('[role="menuitem"]');
  fireEvent.click(items[1]);
  assert.equal(diffArgs, undefined);
  assert.equal(view.queryByTestId("code-runner-version-menu"), null);

  fireEvent.click(view.getByTestId("code-runner-diff-btn"));
  await waitFor(() => {
    assert.ok(view.getByTestId("lite-code-editor-diff"));
    assert.ok(view.getByTestId("code-runner-diff-rollback-btn"));
  });
  assert.equal(diffArgs?.fromVersion, 1);
  assert.equal(diffArgs?.toVersion, 2);

  fireEvent.click(view.getByTestId("code-runner-diff-rollback-btn"));
  await waitFor(() => {
    assert.equal(rolledBackTo, 1);
    assert.ok(view.getByTestId("code-runner-version-btn").textContent?.includes("v3"));
  });
});

test("stale rollback response is discarded when artifact.script_id switches mid-flight", async () => {
  let resolveRollback: ((val: { new_version: number; code: string }) => void) | null = null;
  setCodeRunnerInvokerForTest(async <T,>(cmd: string) => {
    if (cmd === "code_runner_rollback") {
      return await new Promise<T>((resolve) => {
        resolveRollback = (val) => resolve(val as T);
      });
    }
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  let versionChangedCalls = 0;
  const view = render(
    <CodeRunnerPanel
      workspaceId="ws_1"
      artifact={makeArtifact()}
      initialCode={INITIAL_CODE}
      revisions={REVISIONS}
      onVersionChanged={() => { versionChangedCalls += 1; }}
    />,
  );

  fireEvent.click(view.getByTestId("code-runner-version-btn"));
  fireEvent.click(view.getByTestId("code-runner-rollback-v1"));
  await waitFor(() => { assert.ok(resolveRollback); });

  const nextArtifact = makeArtifact({
    script_id: "scr_test_next",
    script_rel_path: "scripts/gee/water_index.js",
    target: { kind: "cloud_gee", language: "javascript", project_id: "demo-proj", bbox: [120, 30, 121, 31], scale_m: 10 },
    current_version: 1,
    parameters: [],
  });
  const nextCode = "var ENABLED = true;\nprint(ENABLED);";
  view.rerender(
    <CodeRunnerPanel
      workspaceId="ws_1"
      artifact={nextArtifact}
      initialCode={nextCode}
      revisions={[]}
      onVersionChanged={() => { versionChangedCalls += 1; }}
    />,
  );

  await act(async () => {
    resolveRollback?.({ new_version: 99, code: "# STALE ROLLBACK CODE" });
    await Promise.resolve();
  });

  const ta = view.getByTestId("lite-code-editor-textarea") as HTMLTextAreaElement;
  assert.equal(ta.value, nextCode);
  assert.ok(view.getByTestId("code-runner-version-btn").textContent?.includes("v1"));
  assert.equal(versionChangedCalls, 0);
});

test("renders error summary banner instead of empty log placeholder when non-traceback failure has no error_line", async () => {
  setCodeRunnerInvokerForTest(async <T,>(cmd: string) => {
    if (cmd === "code_runner_inspect_script") return { findings: [], blocked_reasons: [], approval_id: "apr_err" } as T;
    if (cmd === "code_runner_execute") return { run_id: "run_err_noline", version: 2 } as T;
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  const view = render(<CodeRunnerPanel workspaceId="ws_1" artifact={makeArtifact()} initialCode={INITIAL_CODE} revisions={REVISIONS} />);
  fireEvent.click(view.getByTestId("code-runner-run-btn"));
  await waitFor(() => {
    assert.equal(view.getByTestId("code-runner-panel").getAttribute("data-run-phase"), "running");
  });

  act(() => {
    emitLocalCodeRunnerEvent("code_runner:status", {
      run_id: "run_err_noline",
      script_id: "scr_test001",
      version: 2,
      status: "failed",
      exit_code: -1,
      duration_ms: 4,
      error_summary: "GEO_COMPUTE_WRITE_DENIED: refusing write to forbidden location",
    });
  });

  await waitFor(() => {
    assert.equal(view.getByTestId("code-runner-panel").getAttribute("data-run-phase"), "failed");
    const logBody = view.getByTestId("code-runner-log-body");
    assert.equal(logBody.getAttribute("role"), "alert");
    const summaryEl = view.getByTestId("code-runner-error-summary");
    assert.ok(summaryEl.textContent?.includes("GEO_COMPUTE_WRITE_DENIED"));
    assert.equal(view.queryByTestId("code-runner-jump-line-btn"), null);
    assert.equal(logBody.textContent?.includes("暂无输出日志"), false);
    assert.equal(logBody.textContent?.includes("No logs yet"), false);
  });
});

test("rolling back from v2 to v1 synchronizes both editor code and parameter bar input values", async () => {
  setCodeRunnerInvokerForTest(async <T,>(cmd: string, args?: Record<string, unknown>) => {
    if (cmd === "code_runner_rollback") {
      assert.equal(args?.targetVersion, 1);
      return { new_version: 3, code: "# @param CLOUD_MAX = 20\nCLOUD_MAX = 20\nimport ee\nprint(CLOUD_MAX)" } as T;
    }
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  const view = render(<CodeRunnerPanel workspaceId="ws_1" artifact={makeArtifact()} initialCode={INITIAL_CODE} revisions={REVISIONS} />);
  const paramInput = view.getByTestId("code-runner-param-CLOUD_MAX") as HTMLInputElement;
  assert.equal(paramInput.value, "15");

  fireEvent.click(view.getByTestId("code-runner-version-btn"));
  fireEvent.click(view.getByTestId("code-runner-rollback-v1"));

  await waitFor(() => {
    assert.ok(view.getByTestId("code-runner-version-btn").textContent?.includes("v3"));
    const ta = view.getByTestId("lite-code-editor-textarea") as HTMLTextAreaElement;
    assert.ok(ta.value.includes("CLOUD_MAX = 20"));
    assert.equal((view.getByTestId("code-runner-param-CLOUD_MAX") as HTMLInputElement).value, "20");
  });
});

test("rolling back restores cli_arg parameter values from backend rollback response", async () => {
  const cliArtifact = makeArtifact({
    target: { kind: "local_python_geo_compute", env_name: "geo", network_policy: "deny" },
    script_rel_path: "scripts/ndvi_cli.py",
    parameters: [
      { key: "threshold", label: "threshold", value_type: "number", value: 0.45, default_value: 0.2, bind_mode: "cli_arg" },
      { key: "CLOUD_MAX", label: "CLOUD_MAX", value_type: "integer", value: 15, default_value: 15, bind_mode: "inline_const" },
    ],
  });
  setCodeRunnerInvokerForTest(async <T,>(cmd: string, args?: Record<string, unknown>) => {
    if (cmd === "code_runner_rollback") {
      assert.equal(args?.targetVersion, 1);
      return {
        new_version: 3,
        code: "# @param CLOUD_MAX = 10\nCLOUD_MAX = 10\nprint(CLOUD_MAX)",
        parameters: [
          { key: "threshold", label: "threshold", value_type: "number", value: 0.2, default_value: 0.2, bind_mode: "cli_arg" },
          { key: "CLOUD_MAX", label: "CLOUD_MAX", value_type: "integer", value: 10, default_value: 15, bind_mode: "inline_const" },
        ],
      } as T;
    }
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  const view = render(<CodeRunnerPanel workspaceId="ws_1" artifact={cliArtifact} initialCode={INITIAL_CODE} revisions={REVISIONS} />);
  assert.equal((view.getByTestId("code-runner-param-threshold") as HTMLInputElement).value, "0.45");
  assert.equal((view.getByTestId("code-runner-param-CLOUD_MAX") as HTMLInputElement).value, "15");

  fireEvent.click(view.getByTestId("code-runner-version-btn"));
  fireEvent.click(view.getByTestId("code-runner-rollback-v1"));

  await waitFor(() => {
    assert.ok(view.getByTestId("code-runner-version-btn").textContent?.includes("v3"));
    assert.equal((view.getByTestId("code-runner-param-threshold") as HTMLInputElement).value, "0.2");
    assert.equal((view.getByTestId("code-runner-param-CLOUD_MAX") as HTMLInputElement).value, "10");
  });
});

test("single-line non-traceback error deduplicates stderr pre block and strips raw code prefix", async () => {
  const rawError =
    "GEE_ACCOUNT_NOT_CONFIGURED: 尚未配置 Google Earth Engine 账号，请在「偏好设置 → 数据服务账号 → Google Earth Engine」中填入 Service Account JSON 密钥";
  setCodeRunnerInvokerForTest(async <T,>(cmd: string) => {
    if (cmd === "code_runner_inspect_script") {
      return {
        script_id: "scr_1",
        target_kind: "cloud_gee",
        allowed: true,
        requires_approval: false,
        approval_token: "tok_gee",
        findings: [],
        blocked_reasons: [],
      } as T;
    }
    if (cmd === "code_runner_execute") {
      throw new Error(rawError);
    }
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  const view = render(<CodeRunnerPanel workspaceId="ws_1" artifact={makeArtifact()} initialCode={INITIAL_CODE} revisions={REVISIONS} />);
  fireEvent.click(view.getByTestId("code-runner-run-btn"));

  await waitFor(() => {
    const summary = view.getByTestId("code-runner-error-summary");
    assert.equal(summary.getAttribute("title"), rawError);
    assert.ok(summary.textContent?.includes("偏好设置 → 数据服务账号 → Google Earth Engine"));
    assert.ok(summary.textContent?.includes("(GEE_ACCOUNT_NOT_CONFIGURED)"));
    assert.equal(view.queryByTestId("code-runner-stderr-pre"), null);
  });
});
