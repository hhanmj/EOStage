import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen as tauriListen } from "@tauri-apps/api/event";
import type {
  CodeRunnerArtifactUpdatedEvent,
  CodeRunnerCancelResponse,
  CodeRunnerExecuteResponse,
  CodeRunnerGetScriptResponse,
  CodeRunnerInspectResponse,
  CodeRunnerLogChunkEvent,
  CodeRunnerRegisterScriptRequest,
  CodeRunnerRollbackResponse,
  CodeRunnerStatusEvent,
  CodeRunnerVersionDiffResponse,
  ExecutableScriptArtifact,
  ScriptParameterBinding,
} from "../shell/api/codeRunnerTypes.ts";

export type CodeRunnerEventName =
  | "code_runner:log_chunk"
  | "code_runner:status"
  | "code_runner:artifact_updated";

export type CodeRunnerInvoker = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
export interface CodeRunnerEventFilter { scriptId?: string | null; runId?: string | null; }

let testOverrideInvoker: CodeRunnerInvoker | null = null;
const testResetHooks = new Set<() => void>();
export function registerCodeRunnerTestResetHook(hook: () => void): () => void {
  testResetHooks.add(hook);
  return () => { testResetHooks.delete(hook); };
}
export function setCodeRunnerInvokerForTest(invoker: CodeRunnerInvoker | null): void {
  testOverrideInvoker = invoker;
  if (invoker === null) {
    for (const hook of testResetHooks) hook();
  }
}

function invokeCodeRunner<T>(command: string, args: Record<string, unknown>): Promise<T> {
  return testOverrideInvoker ? testOverrideInvoker<T>(command, args) : tauriInvoke<T>(command, args);
}

export const codeRunnerListScripts = (workspaceId: string, sessionId?: string | null) =>
  invokeCodeRunner<ExecutableScriptArtifact[]>("code_runner_list_scripts", { workspaceId, sessionId: sessionId ?? null });

export const codeRunnerRegisterScript = (payload: CodeRunnerRegisterScriptRequest) =>
  invokeCodeRunner<CodeRunnerGetScriptResponse>("code_runner_register_script", { payload });

export const codeRunnerGetScript = (workspaceId: string, scriptId: string, version?: number | null) =>
  invokeCodeRunner<CodeRunnerGetScriptResponse>("code_runner_get_script", { workspaceId, scriptId, version: version ?? null });

export const codeRunnerInspectScript = (workspaceId: string, scriptId: string, code: string) =>
  invokeCodeRunner<CodeRunnerInspectResponse>("code_runner_inspect_script", { workspaceId, scriptId, code });

export const codeRunnerInspectInlineGee = (code: string) =>
  invokeCodeRunner<CodeRunnerInspectResponse>("code_runner_inspect_inline_gee", { code });

export const codeRunnerExecute = (
  workspaceId: string,
  scriptId: string,
  code: string,
  parameters: ScriptParameterBinding[],
  timeoutSec?: number | null,
  approvalId?: string | null,
) =>
  invokeCodeRunner<CodeRunnerExecuteResponse>("code_runner_execute", {
    workspaceId,
    scriptId,
    code,
    parameters,
    timeoutSec: timeoutSec ?? null,
    approvalId: approvalId ?? null,
  });

export const codeRunnerCancel = (runId: string) =>
  invokeCodeRunner<CodeRunnerCancelResponse>("code_runner_cancel", { runId });

export const codeRunnerGetVersionDiff = (workspaceId: string, scriptId: string, fromVersion: number, toVersion: number) =>
  invokeCodeRunner<CodeRunnerVersionDiffResponse>("code_runner_get_version_diff", { workspaceId, scriptId, fromVersion, toVersion });

export const codeRunnerRollback = (workspaceId: string, scriptId: string, targetVersion: number) =>
  invokeCodeRunner<CodeRunnerRollbackResponse>("code_runner_rollback", { workspaceId, scriptId, targetVersion });

function hasTauriEventBridge(): boolean {
  if (typeof window === "undefined") return false;
  const internals = (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ as Record<string, unknown> | undefined;
  return Boolean(internals && typeof internals.invoke === "function" && typeof internals.transformCallback === "function");
}

function subscribeCodeRunnerEvent<T extends { script_id: string; run_id: string }>(
  eventName: CodeRunnerEventName,
  handler: (payload: T) => void,
  filter?: CodeRunnerEventFilter,
): () => void {
  if (typeof window === "undefined") return () => {};
  let disposed = false;
  let unlistenTauri: (() => void) | null = null;
  const customEventName = `eostage-host:${eventName}`;

  const dispatch = (payload: T | null | undefined) => {
    if (disposed || !payload) return;
    if (filter?.scriptId && payload.script_id !== filter.scriptId) return;
    if (filter?.runId && payload.run_id !== filter.runId) return;
    handler(payload);
  };

  const domListener = (ev: Event) => dispatch((ev as CustomEvent<T>).detail);
  window.addEventListener(customEventName, domListener);

  if (hasTauriEventBridge()) {
    tauriListen<T>(eventName, (event) => dispatch(event.payload))
      .then((unlisten) => {
        if (disposed) {
          try { void Promise.resolve(unlisten()).catch(() => {}); } catch { /* ignore */ }
        } else {
          unlistenTauri = unlisten;
        }
      })
      .catch(() => { /* DOM bridge remains active */ });
  }

  return () => {
    disposed = true;
    window.removeEventListener(customEventName, domListener);
    if (unlistenTauri) {
      const fn = unlistenTauri;
      unlistenTauri = null;
      try { void Promise.resolve(fn()).catch(() => {}); } catch { /* ignore */ }
    }
  };
}

export const subscribeCodeRunnerLogChunk = (
  handler: (event: CodeRunnerLogChunkEvent) => void,
  filter?: CodeRunnerEventFilter,
) => subscribeCodeRunnerEvent("code_runner:log_chunk", handler, filter);

export const subscribeCodeRunnerStatus = (
  handler: (event: CodeRunnerStatusEvent) => void,
  filter?: CodeRunnerEventFilter,
) => subscribeCodeRunnerEvent("code_runner:status", handler, filter);

export const subscribeCodeRunnerArtifactUpdated = (
  handler: (event: CodeRunnerArtifactUpdatedEvent) => void,
  filter?: CodeRunnerEventFilter,
) => subscribeCodeRunnerEvent("code_runner:artifact_updated", handler, filter);

export function emitLocalCodeRunnerEvent<T>(eventName: CodeRunnerEventName, payload: T): void {
  if (typeof window === "undefined") return;
  const EventCtor = (window as unknown as { CustomEvent?: typeof CustomEvent }).CustomEvent ?? CustomEvent;
  window.dispatchEvent(new EventCtor(`eostage-host:${eventName}`, { detail: payload }));
}
