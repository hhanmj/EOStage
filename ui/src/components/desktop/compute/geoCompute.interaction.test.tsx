import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider } from "../../../i18n/index.ts";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "../../../lib/desktopShellBridge.ts";
import { resetWorkspaceComputeMockState } from "../../../lib/workspaceComputeBridge.ts";
import { classifyStreamEvents } from "../../../shell/api/agentStreamLogic.ts";
import type { AgentStreamEvent } from "../../../shell/api/agentBridgeTypes.ts";
import type { GeoComputeOutput, LineageEntry } from "../../../shell/api/workspaceComputeTypes.ts";
import { AgentToolGroupCard } from "../AgentToolGroupCard.tsx";
import { GeoComputeCard } from "./GeoComputeCard.tsx";
import { GeoLineageDrawer } from "./GeoLineageDrawer.tsx";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  resetWorkspaceComputeMockState();
});

const SAMPLE_OUTPUT: GeoComputeOutput = {
  run_id: "run-geo-01",
  workspace_id: "ws-geo",
  target_id: "local",
  status: "succeeded",
  exit_code: 0,
  duration_ms: 1420,
  script: { rel_path: "scripts/ndvi.py", sha256: "abcdef1234567890" },
  env_fingerprint: { kind: "conda", name: "eostage-geo", python_version: "3.11.9" },
  logs: {
    stdout: "NDVI computed cleanly",
    stderr: "",
    truncated: false,
    complete: true,
  },
  artifacts: [
    {
      rel_path: "outputs/ndvi.tif",
      uri: "file:///tmp/outputs/ndvi.tif",
      kind: "geotiff",
      size_bytes: 102400,
      sha256: "112233445566",
      health_check: {
        crs: "EPSG:32648",
        shape: [512, 512],
        dtype: "float32",
        nodata: -9999,
        valid_fraction: 0.942,
        nan_fraction: 0.058,
        stats: { min: -0.2, p2: 0.0, p50: 0.45, p98: 0.82, max: 0.91 },
        warnings: ["MISSING_CRS"],
      },
      quicklook: {
        artifact_id: "ql-1",
        png_rel_path: "outputs/ndvi_ql.png",
        width: 256,
        height: 256,
      },
    },
  ],
  lineage_entry_id: "lin-01",
};

const SAMPLE_ENTRY: LineageEntry = {
  schema_version: 1,
  lineage_entry_id: "lin-01",
  run_id: "run-geo-01",
  workspace_id: "ws-geo",
  timestamp_utc: "2026-04-01T12:00:00Z",
  target_id: "local",
  inputs: [{ alias: "s2_ro", uri: "/tmp/s2", access: "R" }],
  script: { rel_path: "scripts/ndvi.py", sha256: "abcdef1234567890" },
  args: [],
  env_fingerprint: { kind: "conda", name: "eostage-geo", python_version: "3.11.9" },
  exit_code: 0,
  duration_ms: 1420,
  outputs: [{ rel_path: "outputs/ndvi.tif", sha256: "112233445566", size_bytes: 102400 }],
  prev_entry_sha256: "000000",
};

test("Live Rust tool_round event reaches GeoComputeCard through classifyStreamEvents and AgentToolGroupCard", async () => {
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      computeReadQuicklookDataUrl: async () => ({
        data_url:
          "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
        width: 1,
        height: 1,
        size_bytes: 67,
      }),
    },
  } as unknown as DesktopShellBridge);

  // Actual wire shape emitted by crates/insar-agent/src/session.rs for tool_round
  const rustWireEvents = [
    {
      seq: 1,
      kind: "tool_round",
      payload: {
        run_id: "agent-run-1",
        call_id: "call-geo-1",
        tool_id: "geo_compute",
        status: "running",
        summary: "Running geo_compute",
      },
    },
    {
      seq: 2,
      kind: "tool_round",
      payload: {
        run_id: "agent-run-1",
        call_id: "call-geo-1",
        tool_id: "geo_compute",
        status: "done",
        summary: "geo_compute succeeded (1 artifact)",
        duration_ms: 1420,
        geo_compute_output: SAMPLE_OUTPUT,
      },
    },
  ] as unknown as AgentStreamEvent[];

  const streamItems = classifyStreamEvents(rustWireEvents);
  const toolGroup = streamItems.find((item) => item.kind === "tool_group");
  assert.ok(toolGroup && toolGroup.kind === "tool_group");

  let openedLineage: { wsId: string; runId: string } | null = null;
  const { getByTestId, getByRole } = render(
    <I18nProvider>
      <AgentToolGroupCard
        item={toolGroup}
        onOpenLineage={(wsId, runId) => {
          openedLineage = { wsId, runId };
        }}
      />
    </I18nProvider>,
  );

  // GeoComputeCard must auto-render live without manual panel expansion
  const card = getByTestId("geo-compute-card");
  assert.ok(card.textContent?.includes("94.2%"));
  fireEvent.click(getByRole("button", { name: /Lineage & Repro|谱系与复现脚本|来歴と再現スクリプト/i }));
  assert.deepEqual(openedLineage, { wsId: "ws-geo", runId: "run-geo-01" });
});

test("GeoComputeCard renders health metrics, 0.0 != NoData badge, warnings, and validates strict base64 PNG", async () => {
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      computeReadQuicklookDataUrl: async () => ({
        data_url:
          "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
        width: 1,
        height: 1,
        size_bytes: 67,
      }),
    },
  } as unknown as DesktopShellBridge);

  let openedRunId = "";
  const { getByTestId, getByRole } = render(
    <I18nProvider>
      <GeoComputeCard
        output={SAMPLE_OUTPUT}
        onOpenLineage={(_wsId, runId) => {
          openedRunId = runId;
        }}
      />
    </I18nProvider>,
  );

  assert.ok(getByTestId("geo-compute-card").textContent?.includes("94.2%"));
  assert.ok(getByTestId("geo-compute-zero-valid-badge"));
  assert.ok(getByTestId("geo-compute-warning-MISSING_CRS"));

  await waitFor(() => {
    const img = getByTestId("geo-compute-quicklook-img") as HTMLImageElement;
    assert.ok(img.src.startsWith("data:image/png;base64,"));
  });

  fireEvent.click(getByRole("button", { name: /Lineage & Repro|谱系与复现脚本|来歴と再現スクリプト/i }));
  assert.equal(openedRunId, "run-geo-01");

  // Invalid base64 charset must be rejected and never rendered into <img>
  cleanup();
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      computeReadQuicklookDataUrl: async () => ({
        data_url: "data:image/png;base64,not!!valid<svg>",
        width: 1,
        height: 1,
        size_bytes: 16,
      }),
    },
  } as unknown as DesktopShellBridge);

  const badRender = render(
    <I18nProvider>
      <GeoComputeCard output={SAMPLE_OUTPUT} />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(badRender.queryByTestId("geo-compute-quicklook-img") === null);
    assert.match(badRender.getByTestId("geo-compute-card").textContent ?? "", /Invalid offline PNG|无效的离线 PNG|無効なオフライン PNG/);
  });
});

test("GeoLineageDrawer verifies chain, saves repro natively (zero <a download>), closes on Escape, and fails closed", async () => {
  let saveCalledWith: { wsId: string; runId: string } | null = null;
  let closedCount = 0;

  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      computeReadWorkspaceLineage: async () => ({
        workspace_id: "ws-geo",
        entries: [SAMPLE_ENTRY],
        total_entries: 1,
        chain_verified: true,
        chain_error: null,
      }),
      computeReadRunManifest: async () => ({
        workspace_id: "ws-geo",
        run_id: "run-geo-01",
        manifest: { run_id: "run-geo-01" },
        lineage_entry: SAMPLE_ENTRY,
        chain_verified: true,
        repro_script: "#!/usr/bin/env python3\nprint('manifest repro')\n",
      }),
      computeExportReproScript: async () => ({
        workspace_id: "ws-geo",
        run_id: "run-geo-01",
        filename: "repro_run-geo-01.py",
        python_script: "#!/usr/bin/env python3\nprint('exported standalone repro')\n",
        script_sha256: "abcdef1234567890",
        embedded_source: true,
      }),
      computeSaveReproScript: async (wsId, runId) => {
        saveCalledWith = { wsId, runId };
        return {
          ok: true,
          cancelled: false,
          destination: "/tmp/repro_run-geo-01.py",
          bytes_written: 56,
        };
      },
    },
  } as unknown as DesktopShellBridge);

  const { getByTestId, container } = render(
    <I18nProvider>
      <GeoLineageDrawer
        open={true}
        workspaceId="ws-geo"
        initialRunId="run-geo-01"
        onClose={() => {
          closedCount += 1;
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.match(getByTestId("geo-lineage-chain-badge").textContent ?? "", /Verified|已验证|検証済み/i);
  });

  fireEvent.click(getByTestId("geo-lineage-export-repro-btn"));
  await waitFor(() => {
    assert.match(getByTestId("geo-lineage-repro-code").textContent ?? "", /exported standalone repro/);
  });

  // Zero <a download> anchors anywhere in drawer
  assert.equal(container.querySelectorAll("a[download]").length, 0);

  fireEvent.click(getByTestId("geo-lineage-save-repro-btn"));
  await waitFor(() => {
    assert.deepEqual(saveCalledWith, { wsId: "ws-geo", runId: "run-geo-01" });
    assert.match(getByTestId("geo-lineage-saved-notice").textContent ?? "", /repro_run-geo-01\.py/);
  });

  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(closedCount, 1);

  cleanup();
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      computeReadWorkspaceLineage: async () => {
        throw new Error("Lineage hash mismatch");
      },
    },
  } as unknown as DesktopShellBridge);

  const errRender = render(
    <I18nProvider>
      <GeoLineageDrawer open={true} workspaceId="ws-geo" onClose={() => {}} />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.match(errRender.getByTestId("geo-lineage-error").textContent ?? "", /Lineage hash mismatch/);
  });
});
