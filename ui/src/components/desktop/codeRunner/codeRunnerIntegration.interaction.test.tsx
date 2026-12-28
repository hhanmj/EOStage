import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import React, { useState } from "react";
import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider } from "@/i18n";
import type { AgentExportCard } from "@/lib/generated/v3-contracts";
import type { FilePreviewPayloadResult } from "@/lib/bridge";
import { emitLocalCodeRunnerEvent, setCodeRunnerInvokerForTest } from "@/lib/codeRunnerClient";
import {
  getMapLayerRegistrySnapshot,
  resetWorkspace,
  selectWorkspaceBucket,
  updateLayer,
} from "@/lib/mapLayers/mapLayerRegistry";
import type { CodeRunnerFixContext, ExecutableScriptArtifact } from "@/shell/api/codeRunnerTypes";
import { ArtifactFilesPanel } from "../artifacts/ArtifactFilesPanel";
import { GeeScriptConfirmCard, type GeeOpenInCodeRunnerPayload } from "../GeeScriptConfirmCard";
import { CodeRunnerPanel } from "./CodeRunnerPanel";
import { formatCodeRunnerFixPrompt, upsertCodeRunnerArtifactsToMapLayerRegistry } from "./codeRunnerMapBridge";
import { resetCodeRunnerSessionStoreForTest } from "./codeRunnerSessionStore";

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
  resetCodeRunnerSessionStoreForTest();
  resetWorkspace("agent:int-test");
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

test("successful run upserts outputs into MapLayerRegistry with accurate sourceKind and preserves user style on rerun", () => {
  const wsId = "agent:int-test";
  assert.equal(
    upsertCodeRunnerArtifactsToMapLayerRegistry(wsId, LOCAL_SCRIPT, {
      run_id: "run_local_ok", script_id: LOCAL_SCRIPT.script_id, source_kind: "geo_compute",
      files: [{ rel_path: "outputs/code_runs/scr_ndvi_local/ndvi.tif", kind: "geotiff" }],
      layer_records: [], lineage_entry_id: "lin_local_1",
    }),
    1,
  );

  const expectedLocalId = "geo-compute:scr_ndvi_local:outputs_code_runs_scr_ndvi_local_ndvi.tif";
  const localLayer = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), wsId).layersById[expectedLocalId];
  assert.ok(localLayer);
  assert.equal(localLayer.sourceKind, "geo_compute");
  assert.equal(localLayer.id.startsWith("gee:"), false);

  updateLayer(wsId, expectedLocalId, { opacity: 0.45 });
  upsertCodeRunnerArtifactsToMapLayerRegistry(wsId, LOCAL_SCRIPT, {
    run_id: "run_local_ok_2", script_id: LOCAL_SCRIPT.script_id, source_kind: "geo_compute",
    files: [{ rel_path: "outputs/code_runs/scr_ndvi_local/ndvi.tif", kind: "geotiff" }],
    layer_records: [], lineage_entry_id: "lin_local_2",
  });
  assert.equal(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), wsId).layersById[expectedLocalId]?.opacity, 0.45);

  assert.equal(
    upsertCodeRunnerArtifactsToMapLayerRegistry(wsId, GEE_SCRIPT, {
      run_id: "run_gee_ok", script_id: GEE_SCRIPT.script_id, source_kind: "gee_cloud",
      files: [{ rel_path: "outputs/code_runs/scr_gee_water/preview.png", kind: "png" }],
      layer_records: [{
        kind: "gee_tile", layer_key: "water_ndwi", title: "NDWI Water Mask",
        tile_url_template: "https://tiles.example.test/maps/abc/tiles/{z}/{x}/{y}",
        bbox: [120.5, 30.8, 121.8, 31.6],
      }],
      lineage_entry_id: "lin_gee_1",
    }),
    1,
  );
  const geeLayer = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), wsId).layersById["gee-cloud:scr_gee_water:water_ndwi"];
  assert.ok(geeLayer);
  assert.equal(geeLayer.sourceKind, "gee_cloud");
  assert.equal(geeLayer.renderKind, "raster_tiles");
});

test("GeeScriptConfirmCard bridges CloudGee script and parameters into ArtifactFilesPanel CodeRunnerPanel", async () => {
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
            workspaceId="ws_int" files={[]} scripts={[]}
            selectedPath={selectedPath} onSelectPath={setSelectedPath}
            selectedScriptId={selectedScriptId} onSelectScriptId={setSelectedScriptId}
            inlineScriptOverride={inlineOverride}
          />
        )}
      </I18nProvider>
    );
  }

  const view = render(<BridgeHarness />);
  const openBtn = view.getByTestId("gee-open-in-code-runner-btn");
  assert.ok(openBtn.textContent?.includes("在代码面板中编辑运行"));
  fireEvent.click(openBtn);

  await waitFor(() => {
    assert.ok(view.getByTestId("code-runner-panel"));
    assert.ok(view.getByTestId("code-runner-target-badge").textContent?.includes("GEE Cloud"));
    assert.equal((view.getByTestId("lite-code-editor-textarea") as HTMLTextAreaElement).value, "import ee\nprint('hello gee')");
  });
});
