import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_UI = path.resolve(__dirname, "../..");

function readUi(relativePath: string): string {
  return fs.readFileSync(path.join(REPO_UI, relativePath), "utf8");
}

test("P0-1: DesktopAgentWorkbench replays session artifacts when loading a finished session", () => {
  const source = readUi("components/desktop/DesktopAgentWorkbench.tsx");
  const loadStart = source.indexOf("const loadSessionHistory = useCallback");
  const loadEnd = source.indexOf("}, [bridge?.agent", loadStart);
  assert.ok(loadStart > 0 && loadEnd > loadStart, "loadSessionHistory callback must exist");
  const loadBody = source.slice(loadStart, loadEnd);
  assert.ok(
    loadBody.includes("hydrateSessionArtifactsOnLoad("),
    "loadSessionHistory must replay persisted session artifacts instead of skipping historical seqs",
  );
  assert.ok(loadBody.includes("readSessionArtifact"), "replay must read session-scoped artifacts via IPC");
  assert.ok(
    loadBody.includes("firstRunningRunSeq !== null ? Math.max(0, firstRunningRunSeq - 1) : maxLoadedSeq"),
    "loadSessionHistory must align lastProcessedWorkspaceSeqRef for both running and finished sessions",
  );
  assert.ok(
    loadBody.includes("cursorRef.current = maxLoadedSeq;"),
    "loadSessionHistory must set the stream cursor to the loaded history max seq",
  );
  assert.ok(
    loadBody.includes("events: historyEvents"),
    "silent artifact replay must exclude active-run events so live auto-focus stays intact",
  );
  assert.ok(
    !loadBody.includes("if (!runningRun && typeof readSessionArtifact"),
    "artifact replay must also run when a runningRun exists",
  );
  const openHookStart = source.indexOf("onOpenSession: () => {");
  assert.ok(openHookStart > 0, "onOpenSession callback must exist");
  const openHookBody = source.slice(openHookStart, openHookStart + 900);
  assert.ok(
    openHookBody.includes("lastProcessedWorkspaceSeqRef.current = 0"),
    "onOpenSession must reset lastProcessedWorkspaceSeqRef for the target session",
  );
  assert.ok(
    openHookBody.includes("cursorRef.current = 0"),
    "onOpenSession must reset the stream cursor for the target session",
  );
  assert.ok(
    source.includes("hasHydratedSessionArtifact(targetWsId, artId, eventSeq)"),
    "live workspace_sync hydration must dedupe by artifact id + createdAtEventSeq",
  );
});

test("P1-1: cards receive originating event seq/sessionId and bind push-to-map rollback metadata", () => {
  const agent = readUi("components/desktop/DesktopAgentWorkbench.tsx");
  assert.ok(agent.includes("sessionId={activeSessionId}"), "cards must receive sessionId");
  assert.ok(agent.includes("eventSeq={item.seq}"), "cards must receive originating event seq");
  assert.ok(agent.includes("runId={item.run_id}"), "cards must receive originating run id");

  const confirm = readUi("components/desktop/GeeScriptConfirmCard.tsx");
  assert.ok(confirm.includes("originEventSeq: eventSeq"), "approval/download must post originating seq");
  assert.ok(confirm.includes("sessionId,"), "approval/download must post session scope");
  assert.ok(
    confirm.includes("createdAtEventSeq: eventSeq"),
    "GeeScriptConfirmCard push/single/swipe must bind createdAtEventSeq",
  );

  const vector = readUi("components/desktop/GeoVectorArtifactCard.tsx");
  assert.ok(vector.includes("createdAtEventSeq: eventSeq"), "vector card push must bind createdAtEventSeq");
  const vectorClient = readUi("lib/geoVectorClient.ts");
  assert.ok(vectorClient.includes("createdAtEventSeq: options?.createdAtEventSeq"));
});

test("P1-3: fixture edit-resend truncates cloud layers and session delete resets mapLayerStore bucket", () => {
  const agent = readUi("components/desktop/DesktopAgentWorkbench.tsx");
  const editStart = agent.indexOf("const handleEditResendTurn = async");
  const revertStart = agent.indexOf("const handleConfirmRevertAndEdit = async");
  assert.ok(editStart > 0 && revertStart > editStart, "handleEditResendTurn must exist before revert");
  const editBody = agent.slice(editStart, revertStart);
  const fixtureIdx = editBody.indexOf("if (isFixtureMode)");
  assert.ok(fixtureIdx >= 0, "fixture branch must exist");
  const fixtureBranch = editBody.slice(fixtureIdx, editBody.indexOf("if (!activeSessionId || !bridge?.agent)"));
  assert.ok(
    fixtureBranch.includes("truncateWorkspaceGeeLayersFromSeq(agentMapWorkspaceId, beforeSeq)"),
    "fixture edit-resend must roll back cloud layers from the edited turn seq",
  );

  const geoVectorAgent = fs.readFileSync(
    path.resolve(REPO_UI, "../../src-tauri/src/geo_vector_agent.rs"),
    "utf8",
  );
  assert.ok(
    geoVectorAgent.includes("load_session_gee_artifact(app_data_dir, sid, art_id)"),
    "geo_vector_prepare must resolve agent-downloaded GEE artifacts through the session store",
  );
  assert.ok(
    geoVectorAgent.includes("GEE_ARTIFACT_INVALID_SESSION_ID"),
    "geo_vector_prepare must fail closed on invalid session scope instead of using the global store",
  );
  assert.ok(
    !geoVectorAgent.includes("load_gee_artifact(app_data_dir, art_id).or_else"),
    "session-scoped geo_vector_prepare must not fall back to the global artifact store",
  );
  const agentSource = fs.readFileSync(
    path.resolve(REPO_UI, "../../src-tauri/src/agent.rs"),
    "utf8",
  );
  assert.ok(
    agentSource.includes("host_session_scope_from_input(input)"),
    "desktop extension handlers must extract host session scope for geo_vector_prepare",
  );
  const sessionSource = fs.readFileSync(
    path.resolve(REPO_UI, "../../crates/insar-agent/src/session.rs"),
    "utf8",
  );
  assert.ok(
    sessionSource.includes("event_survives_truncate(&event, before_seq)"),
    "session_truncate must keep cross-turn artifact events by created_at_event_seq",
  );

  const desktop = readUi("components/desktop/DesktopWorkbench.tsx");
  const deletedIdx = desktop.indexOf("onSessionDeleted={(deletedId) => {");
  assert.ok(deletedIdx > 0, "history page onSessionDeleted handler must exist");
  const deletedBlock = desktop.slice(deletedIdx, deletedIdx + 900);
  assert.ok(
    deletedBlock.includes("resetWorkspaceLayers(`agent:${deletedId}`)"),
    "onSessionDeleted must resetWorkspaceLayers(agent:<deletedId>)",
  );
  assert.ok(
    deletedBlock.includes("resetWorkspaceGeeLayers(`agent:${deletedId}`)"),
    "onSessionDeleted must also clear cloud layers for the deleted session",
  );
  assert.ok(
    deletedBlock.includes("dropAgentSessionWorkspaceCache(deletedId)"),
    "onSessionDeleted must release per-session workspace caches",
  );
});

test("P2: renderer script submission path is removed and de-editorized copy is used", () => {
  const client = readUi("lib/geeCloudSuiteClient.ts");
  assert.ok(!client.includes("export function geeScriptInspect"), "dead geeScriptInspect export must be removed");
  const geodata = fs.readFileSync(
    path.resolve(REPO_UI, "../../src-tauri/src/geodata_tools.rs"),
    "utf8",
  );
  assert.ok(
    geodata.includes("GEE_SCRIPT_SUBMISSION_FORBIDDEN"),
    "open_geodata_query must reject renderer gee_script_inspect script submission",
  );
  for (const locale of ["zh-CN", "en", "ja"]) {
    const text = readUi(`i18n/locales/${locale}/agent.ts`);
    assert.ok(!text.includes("自定义脚本"), `${locale} locale must not advertise custom script preflight`);
    assert.ok(!text.includes("Custom Script"), `${locale} locale must not advertise custom script preflight`);
    assert.ok(!text.includes("カスタムスクリプト"), `${locale} locale must not advertise custom script preflight`);
  }
  const catalog = readUi("lib/geoscienceSkillsCatalog.ts");
  assert.ok(!catalog.includes("gee_script_inspect"), "skills catalog must not advertise script inspection submission");
});