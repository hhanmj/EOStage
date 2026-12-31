import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import React, { useState } from "react";
import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider } from "@/i18n";
import type { AgentExportCard } from "@/lib/generated/v3-contracts";
import type { FilePreviewPayloadResult } from "@/lib/bridge";
import { emitLocalCodeRunnerEvent, setCodeRunnerInvokerForTest } from "@/lib/codeRunnerClient";
import { setGeeQueryInvokerForTest } from "@/lib/geeCloudSuiteClient";
import { unifiedMapLayerStore } from "@/lib/mapLayers/unifiedMapLayerStore";
import {
  resolveCloudGeeRegistrationBbox,
  type CodeRunnerFixContext,
  type ExecutableScriptArtifact,
  type ScriptRevisionSnapshot,
} from "@/shell/api/codeRunnerTypes";
import { ArtifactFilesPanel, extractWorkspaceScriptRelPath } from "../artifacts/ArtifactFilesPanel";
import { GeeScriptConfirmCard, type GeeOpenInCodeRunnerPayload } from "../GeeScriptConfirmCard";
import { CodeRunnerPanel } from "./CodeRunnerPanel";
import {
  formatCodeRunnerFixPrompt,
  resolveWorkspaceRootDir,
  resolveWorkspaceRootForCodeRunnerEvent,
  upsertCodeRunnerArtifactsToMapLayerRegistry,
} from "./codeRunnerMapBridge";
import {
  MAX_LOG_CHARS,
  MAX_RUN_ID_HISTORY,
  MAX_SESSIONS,
  ensureScriptSession,
  getScriptSession,
  getSessionCountForTest,
  resetCodeRunnerSessionStoreForTest,
  setScriptRegisteredLayers,
  subscribeGlobalCodeRunnerArtifactUpdated,
  updateScriptSession,
} from "./codeRunnerSessionStore";

const LOCAL_SCRIPT: ExecutableScriptArtifact = {
  schema_version: 1, script_id: "scr_ndvi_local", title: "Local NDVI Compute", session_id: "sess_int_1",
  target: { kind: "local_python_geo_compute", env_name: "geo-py311", network_policy: "deny" },
  script_rel_path: "scripts/local/ndvi_compute.py", current_version: 1, parameters: [], zone_r_inputs: [],
  zone_w_output: { workspace_id: "ws_int", output_rel_dir: "outputs/code_runs/scr_ndvi_local", expected_layers: [] },
  timeout_sec: 90, created_at_utc: "2026-12-27T00:00:00Z", updated_at_utc: "2026-12-27T00:00:00Z",
};

const GEE_SCRIPT: ExecutableScriptArtifact = {
  schema_version: 1, script_id: "scr_gee_water", title: "GEE Water Mask", session_id: "sess_int_1",
  target: { kind: "cloud_gee", language: "python", project_id: "demo-gee-proj", bbox: [120.5, 30.8, 121.8, 31.6], scale_m: 10 },
  script_rel_path: "scripts/gee/water_mask.py", current_version: 1, parameters: [], zone_r_inputs: [],
  zone_w_output: { workspace_id: "ws_int", output_rel_dir: "outputs/code_runs/scr_gee_water", expected_layers: [] },
  timeout_sec: 120, created_at_utc: "2026-12-27T00:00:00Z", updated_at_utc: "2026-12-27T00:00:00Z",
};

const PNG_FILE: AgentExportCard = { filename: "quicklook.png", format: "png", path: "/tmp/demo/quicklook.png", size_bytes: 24000 };

afterEach(() => {
  cleanup();
  setCodeRunnerInvokerForTest(null);
  setGeeQueryInvokerForTest(null);
  resetCodeRunnerSessionStoreForTest();
  unifiedMapLayerStore.resetWorkspace("agent:int-test");
});

test("switching between a running script and a non-script artifact preserves and restores live run state and logs", async () => {
  setCodeRunnerInvokerForTest(async <T,>(cmd: string) => {
    if (cmd === "code_runner_inspect_script") return { findings: [], blocked_reasons: [], approval_id: "apr_bg" } as T;
    if (cmd === "code_runner_execute") return { run_id: "run_bg_1", version: 2 } as T;
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  function Harness() {
    const [selectedPath, setSelectedPath] = useState<string | null>(LOCAL_SCRIPT.script_rel_path);
    const [selectedScriptId, setSelectedScriptId] = useState<string | null>(LOCAL_SCRIPT.script_id);
    return (
      <I18nProvider initialLocale="zh-CN">
        <ArtifactFilesPanel
          workspaceId="ws_int" files={[PNG_FILE]} scripts={[LOCAL_SCRIPT]}
          selectedPath={selectedPath} onSelectPath={setSelectedPath}
          selectedScriptId={selectedScriptId} onSelectScriptId={setSelectedScriptId}
          onLoadScript={async () => ({ artifact: LOCAL_SCRIPT, code: "import numpy as np\nprint('step 1')", revisions: [] })}
          onPreviewFile={async (path): Promise<FilePreviewPayloadResult> => ({
            ok: true, kind: "image", path, data_url: "data:image/png;base64,iVBORw0KGgo=", natural_width: 400, natural_height: 300, size_bytes: 24000,
          })}
          onLoadThumbnail={async () => ({ ok: true, data_url: "data:image/png;base64,iVBORw0KGgo=" })}
        />
      </I18nProvider>
    );
  }

  const view = render(<Harness />);
  await waitFor(() => { assert.ok(view.getByTestId("code-runner-panel")); });
  fireEvent.click(view.getByTestId("code-runner-run-btn"));
  await waitFor(() => { assert.equal(view.getByTestId("code-runner-panel").getAttribute("data-run-phase"), "running"); });

  act(() => {
    emitLocalCodeRunnerEvent("code_runner:log_chunk", {
      run_id: "run_bg_1", script_id: LOCAL_SCRIPT.script_id, stream: "stdout", seq: 1, text: "chunk-before-switch\n", truncated: false,
    });
  });

  const pngItem = view.getAllByTestId("files-panel-list-item").find((el) => el.textContent?.includes("quicklook.png"));
  assert.ok(pngItem);
  fireEvent.click(pngItem);
  await waitFor(() => {
    assert.equal(view.queryByTestId("code-runner-panel"), null);
    assert.ok(view.getByTestId(`files-panel-running-badge-${LOCAL_SCRIPT.script_id}`));
  });

  act(() => {
    emitLocalCodeRunnerEvent("code_runner:log_chunk", {
      run_id: "run_bg_1", script_id: LOCAL_SCRIPT.script_id, stream: "stdout", seq: 2, text: "chunk-while-away\n", truncated: false,
    });
  });

  const scriptItem = view.getAllByTestId("files-panel-list-item").find((el) => el.textContent?.includes("ndvi_compute.py"));
  assert.ok(scriptItem);
  fireEvent.click(scriptItem);
  await waitFor(() => {
    assert.equal(view.getByTestId("code-runner-panel").getAttribute("data-run-phase"), "running");
    const logText = view.getByTestId("code-runner-log-body").textContent ?? "";
    assert.ok(logText.includes("chunk-before-switch") && logText.includes("chunk-while-away"));
    assert.ok(view.getByTestId("code-runner-cancel-btn"));
  });
});

test("runtime error after editing code and running still sends non-empty unifiedDiff and errorLine to Agent", async () => {
  setCodeRunnerInvokerForTest(async <T,>(cmd: string) => {
    if (cmd === "code_runner_inspect_script") return { findings: [], blocked_reasons: [], approval_id: "apr_err" } as T;
    if (cmd === "code_runner_execute") return { run_id: "run_err_1", version: 2 } as T;
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  let capturedFix: CodeRunnerFixContext | null = null;
  const view = render(
    <I18nProvider initialLocale="en">
      <CodeRunnerPanel
        workspaceId="ws_int" artifact={LOCAL_SCRIPT}
        initialCode={"threshold = 0.25\nndvi = 0.5\nprint(ndvi > threshold)"}
        onSendErrorToAgent={(ctx) => { capturedFix = ctx; }}
      />
    </I18nProvider>,
  );

  fireEvent.change(view.getByTestId("lite-code-editor-textarea"), {
    target: { value: "threshold = 0.25\nndvi = 1 / 0\nprint(ndvi > threshold)" },
  });
  fireEvent.click(view.getByTestId("code-runner-run-btn"));
  await waitFor(() => { assert.equal(view.getByTestId("code-runner-panel").getAttribute("data-run-phase"), "running"); });

  act(() => {
    emitLocalCodeRunnerEvent("code_runner:log_chunk", {
      run_id: "run_err_1", script_id: LOCAL_SCRIPT.script_id, stream: "stderr", seq: 1,
      text: 'Traceback (most recent call last):\n  File "scripts/local/ndvi_compute.py", line 2, in <module>\nZeroDivisionError: division by zero\nBearer ya29.secret_token_value\n',
      truncated: false,
    });
    emitLocalCodeRunnerEvent("code_runner:status", {
      run_id: "run_err_1", script_id: LOCAL_SCRIPT.script_id, version: 2, status: "failed",
      exit_code: 1, error_line: 2, error_summary: "ZeroDivisionError: division by zero",
    });
  });

  await waitFor(() => { assert.ok(view.getByTestId("code-runner-fix-agent-btn")); });
  fireEvent.click(view.getByTestId("code-runner-fix-agent-btn"));
  assert.ok(capturedFix);
  const fix = capturedFix as CodeRunnerFixContext;
  assert.equal(fix.errorLine, 2);
  assert.ok(fix.unifiedDiff.includes("-L2: ndvi = 0.5") && fix.unifiedDiff.includes("+L2: ndvi = 1 / 0"));
  assert.equal(fix.stderrExcerpt.includes("ya29.secret_token_value"), false);

  const prompt = formatCodeRunnerFixPrompt(fix);
  assert.ok(prompt.includes("scripts/local/ndvi_compute.py") && prompt.includes("L2") && prompt.includes("+L2: ndvi = 1 / 0"));
  assert.equal(prompt.includes("ya29.secret_token_value"), false);
});

test("successful run inspects all genuine spatial outputs, skips non-spatial PNG charts, preserves style, and returns accurate counts", async () => {
  const wsId = "agent:int-test";
  const inspectedPaths: string[] = [];

  const mockInspectLocalFile = async (absPath: string) => {
    inspectedPaths.push(absPath);
    if (absPath.endsWith("ndvi.tif")) {
      return {
        ok: true as const,
        kind: "raster" as const,
        path: absPath,
        file_name: "ndvi.tif",
        extension: ".tif",
        size_bytes: 102400,
        crs: "EPSG:4326",
        wgs84_bbox: [120.1, 30.2, 121.3, 31.4] as [number, number, number, number],
        can_map_preview: true,
        preview_data_url: "data:image/png;base64,iVBORw0KGgo=",
        metadata: { width: 256, height: 256, band_count: 1 },
      };
    }
    if (absPath.endsWith("zones.geojson")) {
      return {
        ok: true as const,
        kind: "vector" as const,
        path: absPath,
        file_name: "zones.geojson",
        extension: ".geojson",
        size_bytes: 4096,
        crs: "EPSG:4326",
        wgs84_bbox: [120.2, 30.3, 121.0, 31.1] as [number, number, number, number],
        can_map_preview: true,
        vector_geojson: {
          type: "FeatureCollection",
          features: [{ type: "Feature", geometry: { type: "Point", coordinates: [120.5, 30.5] }, properties: { id: 1 } }],
        },
        metadata: { feature_count: 1 },
      };
    }
    // Unrenderable raster without valid WGS84 bounds should be skipped cleanly
    return {
      ok: true as const,
      kind: "raster" as const,
      path: absPath,
      file_name: "broken.tif",
      extension: ".tif",
      size_bytes: 1024,
      crs: null,
      wgs84_bbox: null,
      can_map_preview: false,
      preview_data_url: null,
      metadata: {},
    };
  };

  const localRes = await upsertCodeRunnerArtifactsToMapLayerRegistry(
    wsId,
    LOCAL_SCRIPT,
    {
      run_id: "run_local_ok",
      script_id: LOCAL_SCRIPT.script_id,
      source_kind: "geo_compute",
      files: [
        { rel_path: "outputs/code_runs/scr_ndvi_local/histogram.png", kind: "png" },
        { rel_path: "outputs/code_runs/scr_ndvi_local/ndvi.tif", kind: "geotiff" },
        { rel_path: "outputs/code_runs/scr_ndvi_local/zones.geojson", kind: "geojson" },
        { rel_path: "outputs/code_runs/scr_ndvi_local/broken.tif", kind: "geotiff" },
      ],
      layer_records: [],
      lineage_entry_id: "lin_local_1",
    },
    { workspaceRootDir: "/tmp/ws_root", inspectLocalFile: mockInspectLocalFile as any },
  );

  // PNG chart must never be inspected or mounted; broken.tif must be skipped; both ndvi.tif and zones.geojson registered
  assert.equal(localRes.count, 2);
  assert.equal(inspectedPaths.some((p) => p.endsWith("histogram.png")), false);
  assert.ok(inspectedPaths.includes("/tmp/ws_root/outputs/code_runs/scr_ndvi_local/ndvi.tif"));
  assert.ok(inspectedPaths.includes("/tmp/ws_root/outputs/code_runs/scr_ndvi_local/zones.geojson"));
  assert.deepEqual(localRes.bounds, [120.1, 30.2, 121.3, 31.4]);

  const expectedRasterId = "geo-compute:scr_ndvi_local:outputs_code_runs_scr_ndvi_local_ndvi.tif";
  const expectedVectorId = "geo-compute:scr_ndvi_local:outputs_code_runs_scr_ndvi_local_zones.geojson";
  const ws = unifiedMapLayerStore.getWorkspaceSnapshot(wsId);
  const rasterLayer = ws.layersById[expectedRasterId];
  const vectorLayer = ws.layersById[expectedVectorId];

  assert.ok(rasterLayer);
  assert.equal(rasterLayer.origin, "geo_compute");
  assert.equal(rasterLayer.id.startsWith("gee:"), false);
  assert.equal(rasterLayer.payload.renderKind, "cog_image");
  assert.equal(
    rasterLayer.payload.renderKind === "cog_image" ? rasterLayer.payload.imageUrl : undefined,
    "data:image/png;base64,iVBORw0KGgo=",
  );
  assert.deepEqual(
    rasterLayer.payload.renderKind === "cog_image" ? rasterLayer.payload.bounds : undefined,
    [120.1, 30.2, 121.3, 31.4],
  );

  assert.ok(vectorLayer);
  assert.equal(vectorLayer.payload.renderKind, "geojson_vector");
  assert.equal(
    vectorLayer.payload.renderKind === "geojson_vector"
      ? (vectorLayer.payload.data?.features as unknown[]).length
      : 0,
    1,
  );

  unifiedMapLayerStore.setLayerOpacity(wsId, expectedRasterId, 0.45);
  await upsertCodeRunnerArtifactsToMapLayerRegistry(
    wsId,
    LOCAL_SCRIPT,
    {
      run_id: "run_local_ok_2",
      script_id: LOCAL_SCRIPT.script_id,
      source_kind: "geo_compute",
      files: [{ rel_path: "outputs/code_runs/scr_ndvi_local/ndvi.tif", kind: "geotiff" }],
      layer_records: [],
      lineage_entry_id: "lin_local_2",
    },
    { workspaceRootDir: "/tmp/ws_root", inspectLocalFile: mockInspectLocalFile as any },
  );
  assert.equal(
    unifiedMapLayerStore.getWorkspaceSnapshot(wsId).layersById[expectedRasterId]?.style.opacity,
    0.45,
  );

  const geeRes = await upsertCodeRunnerArtifactsToMapLayerRegistry(wsId, GEE_SCRIPT, {
    run_id: "run_gee_ok", script_id: GEE_SCRIPT.script_id, source_kind: "gee_cloud",
    files: [{ rel_path: "outputs/code_runs/scr_gee_water/preview.png", kind: "png" }],
    layer_records: [{
      kind: "gee_tile", layer_key: "water_ndwi", title: "NDWI Water Mask",
      tile_url_template: "https://tiles.example.test/maps/abc/tiles/{z}/{x}/{y}",
      bbox: [120.5, 30.8, 121.8, 31.6],
    }],
    lineage_entry_id: "lin_gee_1",
  });
  assert.equal(geeRes.count, 1);
  const geeLayer =
    unifiedMapLayerStore.getWorkspaceSnapshot(wsId).layersById["gee-cloud:scr_gee_water:water_ndwi"];
  assert.ok(geeLayer);
  assert.equal(geeLayer.origin, "gee_cloud");
  assert.equal(geeLayer.renderKind, "xyz_tile");
});

test("GeeScriptConfirmCard bridges inline CloudGee script via code_runner_inspect_inline_gee and never calls gee_script_inspect query", async () => {
  const codeRunnerCalls: string[] = [];
  const geeCalls: string[] = [];
  setCodeRunnerInvokerForTest(async <T,>(cmd: string) => {
    codeRunnerCalls.push(cmd);
    if (cmd === "code_runner_inspect_inline_gee") {
      return { approval_id: "apr_inline_99", blocked_reasons: [], findings: [] } as T;
    }
    throw new Error(`Unexpected backend code_runner command for inline GEE: ${cmd}`);
  });
  setGeeQueryInvokerForTest(async (req: Record<string, any>) => {
    geeCalls.push(String(req.dataset));
    if (req.dataset === "gee_script_inspect") {
      throw new Error("Forbidden gee_script_inspect query must never be called from UI");
    }
    if (req.dataset === "gee_script_preview") {
      return { script: "import ee\nprint('hello gee')" };
    }
    if (req.dataset === "gee_script_execute") {
      return {
        artifact_id: "art_gee_99",
        title: "Inline Water Mask",
        tile_url_template: "https://tiles.example.test/maps/inline99/tiles/{z}/{x}/{y}",
        bbox: [120.5, 30.8, 121.8, 31.6],
        stdout: "inline gee completed",
      };
    }
    throw new Error(`Unexpected GEE query: ${String(req.dataset)}`);
  });

  const receivedEvents: Array<{ wsId: string; sourceKind: string }> = [];
  const unsub = subscribeGlobalCodeRunnerArtifactUpdated((ev, wsId) => {
    receivedEvents.push({ wsId, sourceKind: ev.source_kind });
  });

  function BridgeHarness() {
    const [inlineOverride, setInlineOverride] = useState<{ artifact: ExecutableScriptArtifact; code: string } | null>(null);
    const [selectedScriptId, setSelectedScriptId] = useState<string | null>(null);
    const [selectedPath, setSelectedPath] = useState<string | null>(null);

    const handleOpen = (payload: GeeOpenInCodeRunnerPayload) => {
      const scriptId = payload.scriptId || "gee_bridged_1";
      const relPath = `scripts/gee/${scriptId}.py`;
      setInlineOverride({
        artifact: {
          ...GEE_SCRIPT, script_id: scriptId, title: payload.title, script_rel_path: relPath,
          target: {
            kind: "cloud_gee", language: payload.language, project_id: payload.projectId ?? null,
            bbox: payload.bbox ?? [-180, -85, 180, 85], scale_m: payload.scaleM ?? null,
          },
        },
        code: payload.code,
      });
      setSelectedScriptId(scriptId);
      setSelectedPath(relPath);
    };

    return (
      <I18nProvider initialLocale="zh-CN">
        <GeeScriptConfirmCard
          toolId="gee_script_inspect"
          toolArgs={{ bbox: [120.5, 30.8, 121.8, 31.6], scale_m: 10, project_id: "demo-gee-proj", script: "import ee\nprint('hello gee')" }}
          summary={{ approval_id: "apr_bridge_1", dataset_id: "COPERNICUS/S2_SR_HARMONIZED", scale_m: 10, env_ready: true }}
          scriptPreview={"import ee\nprint('hello gee')"}
          onOpenInCodeRunner={handleOpen}
        />
        {inlineOverride && (
          <ArtifactFilesPanel
            workspaceId={null} sessionId="sess_inline_1" files={[]} scripts={[]}
            selectedPath={selectedPath} onSelectPath={setSelectedPath}
            selectedScriptId={selectedScriptId} onSelectScriptId={setSelectedScriptId}
            inlineScriptOverride={inlineOverride}
          />
        )}
      </I18nProvider>
    );
  }

  try {
    const view = render(<BridgeHarness />);
    const openBtn = view.getByTestId("gee-open-in-code-runner-btn");
    assert.ok(openBtn.textContent?.includes("在代码面板中编辑运行"));
    fireEvent.click(openBtn);

    await waitFor(() => {
      const panel = view.getByTestId("code-runner-panel");
      assert.equal(panel.getAttribute("data-execution-mode"), "inline_gee");
      assert.equal((view.getByTestId("code-runner-version-btn") as HTMLButtonElement).disabled, true);
      assert.equal((view.getByTestId("code-runner-diff-btn") as HTMLButtonElement).disabled, true);
    });

    fireEvent.click(view.getByTestId("code-runner-run-btn"));
    await waitFor(() => {
      assert.equal(view.getByTestId("code-runner-panel").getAttribute("data-run-phase"), "succeeded");
    });

    assert.deepEqual(codeRunnerCalls, ["code_runner_inspect_inline_gee"]);
    assert.equal(geeCalls.includes("gee_script_inspect"), false);
    assert.deepEqual(
      geeCalls.filter((c) => c !== "gee_script_preview"),
      ["gee_script_execute"],
    );
    assert.equal(receivedEvents.length, 1);
    assert.equal(receivedEvents[0].wsId, "__inline__");
    assert.equal(receivedEvents[0].sourceKind, "gee_cloud");
  } finally {
    unsub();
  }
});

test("unregistered .py file renders read-only with Run disabled and never calls code_runner_inspect_script", async () => {
  let backendCalled = false;
  setCodeRunnerInvokerForTest(async () => {
    backendCalled = true;
    throw new Error("Should not invoke backend for unregistered file");
  });

  const adhocPy: AgentExportCard = { filename: "scratch.py", format: "py", path: "/tmp/demo/scratch.py", size_bytes: 120 };
  const view = render(
    <I18nProvider initialLocale="en">
      <ArtifactFilesPanel
        workspaceId={null} files={[adhocPy]} scripts={[]}
        selectedPath={adhocPy.path} onSelectPath={() => {}}
        onPreviewFile={async (path): Promise<FilePreviewPayloadResult> => ({
          ok: true, kind: "text", path, content: "print('read only')", language_hint: "python", truncated: false, size_bytes: 18,
        })}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    const panel = view.getByTestId("code-runner-panel");
    assert.equal(panel.getAttribute("data-execution-mode"), "readonly_unregistered");
  });
  const runBtn = view.getByTestId("code-runner-run-btn") as HTMLButtonElement;
  assert.equal(runBtn.disabled, true);
  assert.ok(view.getByTestId("code-runner-mode-notice").textContent?.includes("只读预览"));
  fireEvent.click(runBtn);
  assert.equal(backendCalled, false);
});

test("CloudGee JavaScript script disables Run with explicit Python-only notice", async () => {
  const jsGeeArtifact: ExecutableScriptArtifact = {
    ...GEE_SCRIPT,
    script_id: "scr_gee_js",
    script_rel_path: "scripts/gee/water_mask.js",
    target: { kind: "cloud_gee", language: "javascript", bbox: [120.5, 30.8, 121.8, 31.6] },
  };
  const view = render(
    <I18nProvider initialLocale="en">
      <CodeRunnerPanel workspaceId="ws_int" artifact={jsGeeArtifact} initialCode={"Map.addLayer(ee.Image(1));"} />
    </I18nProvider>,
  );
  const runBtn = view.getByTestId("code-runner-run-btn") as HTMLButtonElement;
  assert.equal(runBtn.disabled, true);
  assert.ok(view.getByTestId("code-runner-mode-notice").textContent?.includes("仅支持 Python 脚本"));
});

test("cross-workspace running badge isolation, revision dropdown refresh, and registered layer count display", async () => {
  // Seed a running script in ws_other; ws_int must NOT show its running badge
  ensureScriptSession("ws_other", LOCAL_SCRIPT, "print('other')");
  updateScriptSession("ws_other", LOCAL_SCRIPT.script_id, (prev) => ({
    ...prev,
    runPhase: "running",
    activeRunId: "run_other_ws",
  }));

  let loadCalls = 0;
  setCodeRunnerInvokerForTest(async <T,>(cmd: string) => {
    if (cmd === "code_runner_inspect_script") return { findings: [], blocked_reasons: [], approval_id: "apr_rev" } as T;
    if (cmd === "code_runner_execute") return { run_id: "run_rev_2", version: 2 } as T;
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  const rev1: ScriptRevisionSnapshot = {
    version: 1, created_at_utc: "2026-12-27T00:00:00Z", source: "agent_generated", script_sha256: "a", byte_len: 8, line_count: 1, parameters_snapshot: [],
  };
  const rev2: ScriptRevisionSnapshot = {
    version: 2, created_at_utc: "2026-12-27T00:01:00Z", source: "user_edited", script_sha256: "b", byte_len: 8, line_count: 1, parameters_snapshot: [],
  };

  const view = render(
    <I18nProvider initialLocale="en">
      <ArtifactFilesPanel
        workspaceId="ws_int" files={[]} scripts={[LOCAL_SCRIPT]}
        selectedPath={LOCAL_SCRIPT.script_rel_path} onSelectPath={() => {}}
        selectedScriptId={LOCAL_SCRIPT.script_id} onSelectScriptId={() => {}}
        onLoadScript={async () => {
          loadCalls += 1;
          return loadCalls === 1
            ? { artifact: LOCAL_SCRIPT, code: "print(1)", revisions: [rev1] }
            : { artifact: { ...LOCAL_SCRIPT, current_version: 2 }, code: "print(2)", revisions: [rev1, rev2] };
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => { assert.ok(view.getByTestId("code-runner-panel")); });
  // Running badge from ws_other must NOT leak into ws_int
  assert.equal(view.queryByTestId(`files-panel-running-badge-${LOCAL_SCRIPT.script_id}`), null);

  fireEvent.click(view.getByTestId("code-runner-run-btn"));
  await waitFor(() => { assert.equal(view.getByTestId("code-runner-version-btn").textContent?.includes("v2"), true); });

  // Open version dropdown and verify v2 was refreshed into revisions
  fireEvent.click(view.getByTestId("code-runner-version-btn"));
  await waitFor(() => {
    const menuText = view.getByTestId("code-runner-version-menu").textContent ?? "";
    assert.ok(menuText.includes("v1") && menuText.includes("v2"));
  });

  // Emit terminal succeeded + artifact event with empty layer_records, then set registeredLayerCount=2
  act(() => {
    emitLocalCodeRunnerEvent("code_runner:status", {
      run_id: "run_rev_2", script_id: LOCAL_SCRIPT.script_id, version: 2, status: "succeeded", exit_code: 0,
    });
    emitLocalCodeRunnerEvent("code_runner:artifact_updated", {
      run_id: "run_rev_2", script_id: LOCAL_SCRIPT.script_id, source_kind: "geo_compute",
      files: [{ rel_path: "out/a.tif", kind: "geotiff" }, { rel_path: "out/b.geojson", kind: "geojson" }],
      layer_records: [],
    });
    setScriptRegisteredLayers("ws_int", LOCAL_SCRIPT.script_id, 2, [120, 30, 121, 31]);
  });

  await waitFor(() => {
    const stripText = view.getByTestId("code-runner-artifact-strip").textContent ?? "";
    assert.ok(stripText.includes("2 个文件") && stripText.includes("更新 2 个图层范围"));
  });
});

test("codeRunnerSessionStore bounds log tail to 256 KiB, run IDs to 32, and evicts idle sessions beyond 64", () => {
  ensureScriptSession("ws_cap", LOCAL_SCRIPT, "print(1)");
  const huge = "x".repeat(MAX_LOG_CHARS + 5000);
  const manyIds = Array.from({ length: MAX_RUN_ID_HISTORY + 10 }, (_, i) => `run_${i}`);
  updateScriptSession("ws_cap", LOCAL_SCRIPT.script_id, (prev) => ({
    ...prev,
    stdoutText: huge,
    finishedRunIds: manyIds,
    previousRunIds: manyIds,
    runPhase: "running",
    activeRunId: "run_keep_alive",
  }));

  const capped = getScriptSession("ws_cap", LOCAL_SCRIPT.script_id);
  assert.ok(capped);
  assert.equal(capped.stdoutText.length, MAX_LOG_CHARS);
  assert.equal(capped.logsTruncated, true);
  assert.equal(capped.finishedRunIds.length, MAX_RUN_ID_HISTORY);
  assert.equal(capped.previousRunIds.length, MAX_RUN_ID_HISTORY);

  for (let i = 0; i < MAX_SESSIONS + 12; i += 1) {
    ensureScriptSession("ws_cap", { ...LOCAL_SCRIPT, script_id: `idle_scr_${i}` }, `print(${i})`);
  }
  assert.equal(getSessionCountForTest() <= MAX_SESSIONS, true);
  // Active running session must never be evicted
  assert.ok(getScriptSession("ws_cap", LOCAL_SCRIPT.script_id));
});

test("GeeScriptConfirmCard done state shows Open in Code Runner button using hydrated script preview", async () => {
  setGeeQueryInvokerForTest(async (req: Record<string, any>) => {
    if (req.dataset === "gee_script_preview") {
      return { script: "import ee\nprint('hydrated script')" };
    }
    if (req.dataset === "gee_script_execute") {
      return { title: "Done Hydrated Layer", stats: { mean: 0.42 } };
    }
    throw new Error(`Unexpected GEE query: ${String(req.dataset)}`);
  });

  let openedPayload: GeeOpenInCodeRunnerPayload | null = null;
  const view = render(
    <I18nProvider initialLocale="en">
      <GeeScriptConfirmCard
        toolId="gee_script_inspect"
        toolArgs={{ bbox: [120.5, 30.8, 121.8, 31.6], script: "[local-reference]" }}
        summary={{ approval_id: "apr_hyd_1", dataset_id: "COPERNICUS/S2_SR_HARMONIZED", env_ready: true }}
        onOpenInCodeRunner={(p) => { openedPayload = p; }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    const approveBtn = view.getByTestId("gee-approve-run-script-btn") as HTMLButtonElement;
    assert.equal(approveBtn.disabled, false);
  });

  fireEvent.click(view.getByTestId("gee-approve-run-script-btn"));

  await waitFor(() => {
    assert.ok(view.getByTestId("gee-artifact-card"));
    assert.ok(view.getByTestId("gee-artifact-open-in-code-runner-btn"));
  });

  fireEvent.click(view.getByTestId("gee-artifact-open-in-code-runner-btn"));
  assert.ok(openedPayload);
  assert.equal((openedPayload as GeeOpenInCodeRunnerPayload).code, "import ee\nprint('hydrated script')");
});

test("resolveWorkspaceRootDir resolves parent directory of scratch_root when root_dir is null and bridges scratch-relative outputs", async () => {
  assert.equal(
    resolveWorkspaceRootDir(null, "/app/workspaces/ws_default/scratch"),
    "/app/workspaces/ws_default",
  );
  assert.equal(
    resolveWorkspaceRootDir("  ", "/app/workspaces/ws_default/scratch/"),
    "/app/workspaces/ws_default",
  );
  assert.equal(
    resolveWorkspaceRootDir("/custom/root", "/app/workspaces/ws_default/scratch"),
    "/custom/root",
  );

  const resolvedRoot = resolveWorkspaceRootDir(null, "/app/workspaces/ws_default/scratch");
  const inspectedPaths: string[] = [];
  const res = await upsertCodeRunnerArtifactsToMapLayerRegistry(
    "agent:int-test",
    LOCAL_SCRIPT,
    {
      run_id: "run_scratch_parent",
      script_id: LOCAL_SCRIPT.script_id,
      source_kind: "geo_compute",
      files: [{ rel_path: "scratch/outputs/ndvi.tif", kind: "geotiff" }],
      layer_records: [],
      lineage_entry_id: "lin_scratch_1",
    },
    {
      workspaceRootDir: resolvedRoot,
      inspectLocalFile: (async (absPath: string) => {
        inspectedPaths.push(absPath);
        return {
          ok: true as const,
          kind: "raster" as const,
          path: absPath,
          file_name: "ndvi.tif",
          extension: ".tif",
          size_bytes: 2048,
          crs: "EPSG:4326",
          wgs84_bbox: [120.0, 30.0, 121.0, 31.0] as [number, number, number, number],
          can_map_preview: true,
          preview_data_url: "data:image/png;base64,iVBORw0KGgo=",
          metadata: { width: 128, height: 128, band_count: 1 },
        };
      }) as any,
    },
  );
  assert.equal(res.count, 1);
  assert.deepEqual(inspectedPaths, ["/app/workspaces/ws_default/scratch/outputs/ndvi.tif"]);
});

test("goto-map button forwards current script registeredLayerBounds so stale zoomCommand from region A never hijacks region B", async () => {
  const wsId = "agent:int-test";
  // Register region A with autoZoom=true so viewportCommand points to region A
  unifiedMapLayerStore.upsertLayer(
    wsId,
    {
      id: "gee-cloud:region-a:layer",
      title: "Region A",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      bbox: [10.0, 10.0, 11.0, 11.0],
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://tiles.example.test/region-a/{z}/{x}/{y}",
        bounds: [10.0, 10.0, 11.0, 11.0],
      },
      style: { visible: true, opacity: 0.9 },
    },
    { autoZoom: true },
  );
  assert.deepEqual(
    unifiedMapLayerStore.getWorkspaceSnapshot(wsId).viewportCommand?.bbox,
    [10.0, 10.0, 11.0, 11.0],
  );

  let navigatedBounds: [number, number, number, number] | null | undefined;
  const view = render(
    <I18nProvider initialLocale="en">
      <CodeRunnerPanel
        workspaceId="ws_int"
        artifact={LOCAL_SCRIPT}
        initialCode={"print('region B')"}
        onNavigateToMap={(bounds) => { navigatedBounds = bounds; }}
      />
    </I18nProvider>,
  );

  // Simulate region B artifact registered silently (autoZoom=false) with bounds [120.5, 30.8, 121.8, 31.6]
  act(() => {
    updateScriptSession("ws_int", LOCAL_SCRIPT.script_id, (prev) => ({
      ...prev,
      runPhase: "succeeded",
      lastArtifactEvent: {
        run_id: "run_region_b",
        script_id: LOCAL_SCRIPT.script_id,
        source_kind: "geo_compute",
        files: [{ rel_path: "outputs/region_b.tif", kind: "geotiff" }],
        layer_records: [],
      },
    }));
    setScriptRegisteredLayers("ws_int", LOCAL_SCRIPT.script_id, 1, [120.5, 30.8, 121.8, 31.6]);
  });

  await waitFor(() => { assert.ok(view.getByTestId("code-runner-goto-map-btn")); });
  fireEvent.click(view.getByTestId("code-runner-goto-map-btn"));
  assert.deepEqual(navigatedBounds, [120.5, 30.8, 121.8, 31.6]);
});

test("exported file sharing basename with registered script stays read-only and never loads unrelated script", async () => {
  const registered: ExecutableScriptArtifact = {
    ...LOCAL_SCRIPT,
    script_id: "scr_nested_run",
    title: "Nested Runner",
    script_rel_path: "scripts/local/run.py",
  };
  const unrelatedExport: AgentExportCard = {
    filename: "run.py",
    format: "py",
    path: "/exports/run.py",
    size_bytes: 64,
  };
  let getScriptCalled = false;
  const view = render(
    <I18nProvider initialLocale="en">
      <ArtifactFilesPanel
        workspaceId="ws_int"
        files={[unrelatedExport]}
        scripts={[registered]}
        selectedPath={unrelatedExport.path}
        onSelectPath={() => {}}
        onLoadScript={async () => {
          getScriptCalled = true;
          return { artifact: registered, code: "print('wrong registered script')", revisions: [] };
        }}
        onPreviewFile={async (path): Promise<FilePreviewPayloadResult> => ({
          ok: true,
          kind: "text",
          path,
          content: "print('exported copy only')",
          language_hint: "python",
          truncated: false,
          size_bytes: 27,
        })}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    const panel = view.getByTestId("code-runner-panel");
    assert.equal(panel.getAttribute("data-execution-mode"), "readonly_unregistered");
    assert.equal((view.getByTestId("code-runner-run-btn") as HTMLButtonElement).disabled, true);
  });
  assert.equal(getScriptCalled, false);
});

test("inline GEE reruns reuse a stable layer_key so MapLayerRegistry updates one layer in place", async () => {
  let execCount = 0;
  setCodeRunnerInvokerForTest(async <T,>(cmd: string) => {
    if (cmd === "code_runner_inspect_inline_gee") {
      return {
        approval_id: "apr_stable",
        findings: [],
        blocked_reasons: [],
      } as T;
    }
    throw new Error(`Unexpected code_runner cmd: ${cmd}`);
  });
  setGeeQueryInvokerForTest(async (req: Record<string, any>) => {
    if (req.dataset === "gee_script_execute") {
      execCount += 1;
      return {
        artifact_id: `gee_art_run_${execCount}`,
        title: `Inline GEE Run ${execCount}`,
        summary: `Run ${execCount} ok`,
        tile_url_template: `https://earthengine.googleapis.com/v1/run_${execCount}/{z}/{x}/{y}`,
        bbox: [120.5, 30.8, 121.8, 31.6],
      };
    }
    throw new Error(`Unexpected GEE query: ${String(req.dataset)}`);
  });

  const events: Array<{ layerKey: string | undefined; lineageId: string | undefined }> = [];
  const unsub = subscribeGlobalCodeRunnerArtifactUpdated((event) => {
    const rec = event.layer_records[0] as Record<string, unknown> | undefined;
    events.push({
      layerKey: typeof rec?.layer_key === "string" ? rec.layer_key : undefined,
      lineageId: event.lineage_entry_id,
    });
  });

  const inlineArtifact: ExecutableScriptArtifact = {
    ...GEE_SCRIPT,
    script_id: "gee_inline_stable",
    script_rel_path: "scripts/gee/inline_stable.py",
  };

  try {
    const view = render(
      <I18nProvider initialLocale="en">
        <CodeRunnerPanel
          workspaceId="__inline__"
          artifact={inlineArtifact}
          initialCode={"import ee\nprint('run')"}
          executionMode="inline_gee"
        />
      </I18nProvider>,
    );

    fireEvent.click(view.getByTestId("code-runner-run-btn"));
    await waitFor(() => { assert.equal(events.length, 1); });

    fireEvent.click(view.getByTestId("code-runner-run-btn"));
    await waitFor(() => { assert.equal(events.length, 2); });

    assert.equal(events[0].layerKey, "gee_layer_0");
    assert.equal(events[1].layerKey, "gee_layer_0");
    assert.equal(events[0].lineageId, "gee_art_run_1");
    assert.equal(events[1].lineageId, "gee_art_run_2");
  } finally {
    unsub();
  }
});

test("unregistered workspace scripts/*.py offers Register & Enable Editing and upgrades to backend_registered", async () => {
  const registeredPayloads: Array<Record<string, unknown>> = [];
  const registeredArtifact: ExecutableScriptArtifact = {
    ...LOCAL_SCRIPT,
    script_id: "adhoc_slope",
    title: "adhoc_slope.py",
    script_rel_path: "scripts/adhoc_slope.py",
    current_version: 1,
  };
  const rev1: ScriptRevisionSnapshot = {
    version: 1,
    created_at_utc: "2026-12-29T00:00:00Z",
    source: "agent_generated",
    script_sha256: "deadbeef",
    byte_len: 19,
    line_count: 1,
    parameters_snapshot: [],
  };

  setCodeRunnerInvokerForTest(async <T,>(cmd: string, args?: Record<string, unknown>) => {
    if (cmd === "code_runner_register_script") {
      registeredPayloads.push((args?.payload as Record<string, unknown>) ?? {});
      return {
        artifact: registeredArtifact,
        code: "print('hello slope')",
        revisions: [rev1],
      } as T;
    }
    if (cmd === "code_runner_get_script") {
      return {
        artifact: registeredArtifact,
        code: "print('hello slope')",
        revisions: [rev1],
      } as T;
    }
    throw new Error(`Unexpected cmd: ${cmd}`);
  });

  let registeredCallbackId: string | null = null;
  const adhocWorkspacePy: AgentExportCard = {
    filename: "adhoc_slope.py",
    format: "py",
    path: "/tmp/ws/scripts/adhoc_slope.py",
    size_bytes: 19,
  };

  function RegisterHarness() {
    const [selectedPath, setSelectedPath] = useState<string | null>(adhocWorkspacePy.path);
    const [selectedScriptId, setSelectedScriptId] = useState<string | null>(null);
    return (
      <I18nProvider initialLocale="en">
        <ArtifactFilesPanel
          workspaceId="ws_int"
          sessionId="sess_reg_1"
          files={[adhocWorkspacePy]}
          scripts={[]}
          selectedPath={selectedPath}
          onSelectPath={setSelectedPath}
          selectedScriptId={selectedScriptId}
          onSelectScriptId={setSelectedScriptId}
          onScriptRegistered={(art) => {
            registeredCallbackId = art.script_id;
          }}
          onPreviewFile={async (path): Promise<FilePreviewPayloadResult> => ({
            ok: true,
            kind: "text",
            path,
            content: "print('hello slope')",
            language_hint: "python",
            truncated: false,
            size_bytes: 20,
          })}
        />
      </I18nProvider>
    );
  }

  const view = render(<RegisterHarness />);
  await waitFor(() => {
    const panel = view.getByTestId("code-runner-panel");
    assert.equal(panel.getAttribute("data-execution-mode"), "readonly_unregistered");
    assert.ok(view.queryByTestId("code-runner-register-script-btn") !== null);
  });

  assert.equal((view.getByTestId("code-runner-run-btn") as HTMLButtonElement).disabled, true);
  fireEvent.click(view.getByTestId("code-runner-register-script-btn"));

  await waitFor(() => {
    const panel = view.getByTestId("code-runner-panel");
    assert.equal(panel.getAttribute("data-execution-mode"), "backend_registered");
    assert.equal((view.getByTestId("code-runner-run-btn") as HTMLButtonElement).disabled, false);
  });

  assert.equal(registeredPayloads.length, 1);
  assert.equal(registeredPayloads[0].script_rel_path, "scripts/adhoc_slope.py");
  assert.equal(registeredCallbackId, "adhoc_slope");
});

test("resolveCloudGeeRegistrationBbox defers omitted bbox to [0,0,0,0] and CloudGee raster_image preview_data_url mounts with bbox", async () => {
  assert.deepEqual(resolveCloudGeeRegistrationBbox(null), [0, 0, 0, 0]);
  assert.deepEqual(resolveCloudGeeRegistrationBbox(undefined), [0, 0, 0, 0]);
  assert.deepEqual(resolveCloudGeeRegistrationBbox([0, 0, 0, 0]), [0, 0, 0, 0]);
  assert.deepEqual(
    resolveCloudGeeRegistrationBbox([116.2, 39.8, 116.6, 40.1]),
    [116.2, 39.8, 116.6, 40.1],
  );

  // CloudGee artifact registered with deferred [0,0,0,0] bbox gets real bounds from layer_records.bbox
  const deferredGee: ExecutableScriptArtifact = {
    ...GEE_SCRIPT,
    script_id: "gee_deferred_aoi",
    target: { kind: "cloud_gee", language: "python", bbox: [0, 0, 0, 0] },
  };
  const res = await upsertCodeRunnerArtifactsToMapLayerRegistry(
    "agent:int-test",
    deferredGee,
    {
      run_id: "cr_png_fallback_1",
      script_id: deferredGee.script_id,
      source_kind: "gee_cloud",
      lineage_entry_id: "le-cr_png_fallback_1",
      files: [{ rel_path: "outputs/code_runs/gee_deferred_aoi/cr_png_fallback_1_preview.png", kind: "png" }],
      layer_records: [
        {
          layer_key: "gee_preview_0",
          kind: "raster_image",
          preview_data_url: "data:image/png;base64,iVBORw0KGgo=",
          bbox: [116.2, 39.8, 116.6, 40.1],
        },
      ],
    },
  );
  assert.equal(res.count, 1);
  assert.deepEqual(res.bounds, [116.2, 39.8, 116.6, 40.1]);
  const layer =
    unifiedMapLayerStore.getWorkspaceSnapshot("agent:int-test").layersById["gee-cloud:gee_deferred_aoi:gee_preview_0"];
  assert.ok(layer !== undefined);
  assert.equal(layer?.payload.renderKind, "cog_image");
  assert.deepEqual(layer?.bbox, [116.2, 39.8, 116.6, 40.1]);
});

test("extractWorkspaceScriptRelPath enforces workspaceRootDir and ArtifactFilesPanel ignores stale post-await registration after workspace switch", async () => {
  // External absolute paths containing /scripts/ or /scratch/ must be rejected when workspaceRootDir is known
  assert.equal(extractWorkspaceScriptRelPath("/other_dir/scripts/helper.py", "/tmp/ws"), null);
  assert.equal(extractWorkspaceScriptRelPath("/tmp/ws_other/scripts/helper.py", "/tmp/ws"), null);
  assert.equal(extractWorkspaceScriptRelPath("/tmp/ws/scripts/helper.py", "/tmp/ws"), "scripts/helper.py");
  assert.equal(extractWorkspaceScriptRelPath("/tmp/ws/scratch/run_1.py", "/tmp/ws"), "scratch/run_1.py");
  assert.equal(extractWorkspaceScriptRelPath("C:\\Other\\scripts\\helper.py", "C:\\WS"), null);
  assert.equal(extractWorkspaceScriptRelPath("C:\\WS\\scripts\\helper.py", "C:\\WS"), "scripts/helper.py");

  const wsFile: AgentExportCard = {
    filename: "slow_reg.py",
    format: "py",
    path: "/tmp/ws_a/scripts/slow_reg.py",
    size_bytes: 18,
  };
  const externalFile: AgentExportCard = {
    filename: "external.py",
    format: "py",
    path: "/other_mount/scripts/external.py",
    size_bytes: 18,
  };

  let resolveRegister!: (value: {
    artifact: ExecutableScriptArtifact;
    code: string;
    revisions: ScriptRevisionSnapshot[];
  }) => void;
  let onScriptRegisteredCalls = 0;

  function StaleGuardHarness({
    wsId,
    wsRoot,
    file,
  }: {
    wsId: string;
    wsRoot: string;
    file: AgentExportCard;
  }) {
    return (
      <I18nProvider initialLocale="en">
        <ArtifactFilesPanel
          workspaceId={wsId}
          workspaceRootDir={wsRoot}
          sessionId="sess_a"
          files={[file]}
          scripts={[]}
          selectedPath={file.path}
          onSelectPath={() => {}}
          onRegisterScript={() =>
            new Promise((resolve) => {
              resolveRegister = resolve;
            })
          }
          onScriptRegistered={() => {
            onScriptRegisteredCalls += 1;
          }}
          onPreviewFile={async (path): Promise<FilePreviewPayloadResult> => ({
            ok: true,
            kind: "text",
            path,
            content: "print('hi')",
            language_hint: "python",
            truncated: false,
            size_bytes: 11,
          })}
        />
      </I18nProvider>
    );
  }

  // External file under /other_mount/scripts/ must NOT show Register button when workspaceRootDir is /tmp/ws_a
  const extView = render(
    <StaleGuardHarness wsId="ws_a" wsRoot="/tmp/ws_a" file={externalFile} />,
  );
  await waitFor(() => {
    assert.equal(
      extView.getByTestId("code-runner-panel").getAttribute("data-execution-mode"),
      "readonly_unregistered",
    );
  });
  assert.ok(extView.queryByTestId("code-runner-register-script-btn") === null);
  cleanup();

  // Start registration in ws_a, switch to ws_b before it resolves, then settle the old promise
  const view = render(<StaleGuardHarness wsId="ws_a" wsRoot="/tmp/ws_a" file={wsFile} />);
  await waitFor(() => {
    assert.ok(view.queryByTestId("code-runner-register-script-btn") !== null);
  });
  fireEvent.click(view.getByTestId("code-runner-register-script-btn"));

  const wsBFile: AgentExportCard = {
    filename: "other_ws.py",
    format: "py",
    path: "/tmp/ws_b/scripts/other_ws.py",
    size_bytes: 18,
  };
  view.rerender(<StaleGuardHarness wsId="ws_b" wsRoot="/tmp/ws_b" file={wsBFile} />);
  await waitFor(() => {
    assert.equal(
      view.getByTestId("code-runner-panel").getAttribute("data-execution-mode"),
      "readonly_unregistered",
    );
  });

  await act(async () => {
    resolveRegister({
      artifact: {
        ...LOCAL_SCRIPT,
        script_id: "slow_reg",
        script_rel_path: "scripts/slow_reg.py",
        zone_w_output: {
          workspace_id: "ws_a",
          output_rel_dir: "outputs/code_runs/slow_reg",
          expected_layers: [],
        },
      },
      code: "print('hi')",
      revisions: [],
    });
    await Promise.resolve();
  });

  // Stale ws_a resolution must NOT fire onScriptRegistered or promote ws_b's script
  assert.equal(onScriptRegisteredCalls, 0);
  assert.equal(
    view.getByTestId("code-runner-panel").getAttribute("data-execution-mode"),
    "readonly_unregistered",
  );
});

test("ArtifactFilesPanel disables registration for truncated script previews so full files cannot be overwritten", async () => {
  let registerCalls = 0;
  const hugeFile: AgentExportCard = {
    path: "/tmp/ws_trunc/scripts/huge.py",
    filename: "huge.py",
    format: "py",
    size_bytes: 1_500_000,
  };

  const view = render(
    <I18nProvider>
      <ArtifactFilesPanel
        files={[hugeFile]}
        scripts={[]}
        selectedPath={hugeFile.path}
        onSelectPath={() => {}}
        workspaceId="ws_trunc"
        workspaceRootDir="/tmp/ws_trunc"
        sessionId="sess_trunc"
        onPreviewFile={async (path): Promise<FilePreviewPayloadResult> => ({
          ok: true,
          kind: "text",
          path,
          content: "# truncated preview\nprint('part 1')\n",
          language_hint: "python",
          truncated: true,
          size_bytes: 1_500_000,
        })}
        onRegisterScript={async () => {
          registerCalls += 1;
          throw new Error("must not be called for truncated preview");
        }}
      />
    </I18nProvider>,
  );

  const registerBtn = await view.findByTestId("code-runner-register-script-btn");
  assert.equal((registerBtn as HTMLButtonElement).disabled, true);
  const note = await view.findByTestId("code-runner-register-disabled-note");
  assert.ok(note.textContent && note.textContent.length > 0);

  fireEvent.click(registerBtn);
  await Promise.resolve();
  assert.equal(registerCalls, 0);
});

test("Cross-workspace geo_compute completion resolves originating workspace root instead of active workspace root", async () => {
  const mapWsId = "agent:cross-ws-root-test" as const;
  unifiedMapLayerStore.resetWorkspace(mapWsId);

  const workspaceRootById = new Map<string, string | null>([
    ["ws_a", "/tmp/ws_a"],
    ["ws_b", "/tmp/ws_b"],
  ]);

  // User switched to ws_b while a native geo_compute run in ws_a finishes
  const resolvedWsARoot = resolveWorkspaceRootForCodeRunnerEvent({
    eventWorkspaceId: "ws_a",
    activeWorkspaceId: "ws_b",
    activeWorkspaceRootDir: "/tmp/ws_b",
    workspaceRootById,
  });
  assert.equal(resolvedWsARoot, "/tmp/ws_a");

  // Unknown non-active workspace must NOT fall back to ws_b's root
  const resolvedUnknownRoot = resolveWorkspaceRootForCodeRunnerEvent({
    eventWorkspaceId: "ws_unknown",
    activeWorkspaceId: "ws_b",
    activeWorkspaceRootDir: "/tmp/ws_b",
    workspaceRootById,
  });
  assert.equal(resolvedUnknownRoot, null);

  const wsAArtifact: ExecutableScriptArtifact = {
    ...LOCAL_SCRIPT,
    script_id: "native_ws_a_run",
    script_rel_path: "scripts/native_ws_a_run.py",
    zone_w_output: {
      workspace_id: "ws_a",
      output_rel_dir: "outputs/code_runs/native_ws_a_run",
      expected_layers: [],
    },
  };

  const inspectedPaths: string[] = [];
  const res = await upsertCodeRunnerArtifactsToMapLayerRegistry(
    mapWsId,
    wsAArtifact,
    {
      workspace_id: "ws_a",
      script_id: "native_ws_a_run",
      run_id: "run_ws_a_1",
      source_kind: "geo_compute",
      lineage_entry_id: "lin_ws_a_1",
      files: [
        {
          rel_path: "outputs/code_runs/native_ws_a_run/ndvi.tif",
          kind: "geotiff",
        },
      ],
      layer_records: [],
    },
    {
      autoZoom: false,
      workspaceRootDir: resolvedWsARoot,
      inspectLocalFile: (async (absPath: string) => {
        inspectedPaths.push(absPath);
        return {
          ok: true as const,
          kind: "raster" as const,
          path: absPath,
          file_name: "ndvi.tif",
          extension: ".tif",
          size_bytes: 2048,
          crs: "EPSG:4326",
          wgs84_bbox: [120.1, 30.2, 121.3, 31.4] as [number, number, number, number],
          can_map_preview: true,
          preview_data_url: "data:image/png;base64,iVBORw0KGgo=",
          metadata: {},
        };
      }) as any,
    },
  );
  assert.equal(res.count, 1);
  assert.deepEqual(inspectedPaths, [
    "/tmp/ws_a/outputs/code_runs/native_ws_a_run/ndvi.tif",
  ]);
  const expectedId = "geo-compute:native_ws_a_run:outputs_code_runs_native_ws_a_run_ndvi.tif";
  const layer = unifiedMapLayerStore.getWorkspaceSnapshot(mapWsId).layersById[expectedId];
  assert.ok(layer);
  assert.equal(layer.origin, "geo_compute");
  assert.deepEqual(
    layer.payload.renderKind === "cog_image" ? layer.payload.bounds : undefined,
    [120.1, 30.2, 121.3, 31.4],
  );
});
