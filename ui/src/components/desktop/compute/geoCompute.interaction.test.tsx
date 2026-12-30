import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider, setCurrentLocale } from "../../../i18n/index.ts";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "../../../lib/desktopShellBridge.ts";
import { resetWorkspaceComputeMockState } from "../../../lib/workspaceComputeBridge.ts";
import { resolveAgentToolDisplayName } from "../../../shell/api/agentLogic.ts";
import { classifyStreamEvents } from "../../../shell/api/agentStreamLogic.ts";
import type { AgentStreamEvent } from "../../../shell/api/agentBridgeTypes.ts";
import type { GeoComputeOutput, LineageEntry } from "../../../shell/api/workspaceComputeTypes.ts";
import { resolveToolSemanticMeta } from "../agent/agentToolSemantics.tsx";
import { AgentToolGroupCard } from "../AgentToolGroupCard.tsx";
import { GeoComputeCard } from "./GeoComputeCard.tsx";
import { GeoLineageDrawer } from "./GeoLineageDrawer.tsx";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  resetWorkspaceComputeMockState();
  setCurrentLocale("zh-CN");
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

test("geo_compute resolves localized display names, accurate subtitle, clean system env badge, and z-[1200] lineage drawer", async () => {
  setCurrentLocale("zh-CN");
  assert.equal(resolveAgentToolDisplayName("geo_compute"), "空间计算与分析");
  setCurrentLocale("en");
  assert.equal(resolveAgentToolDisplayName("geo_compute"), "Spatial computation");
  setCurrentLocale("ja");
  assert.equal(resolveAgentToolDisplayName("geo_compute"), "空間演算・解析");
  setCurrentLocale("zh-CN");

  const sem = resolveToolSemanticMeta("geo_compute");
  assert.equal(sem.defaultBriefZh, "运行受控 Python 地理计算");
  assert.notEqual(sem.defaultBriefZh, "执行辅助诊断与上下文读取");

  // Running tool_round without geo_compute_output falls back to accurate brief (never "执行辅助诊断与上下文读取")
  const runningStream = classifyStreamEvents([
    {
      seq: 1,
      kind: "tool_round",
      payload: {
        run_id: "agent-run-2",
        call_id: "call-geo-running",
        tool_id: "geo_compute",
        status: "running",
      },
    },
  ] as unknown as AgentStreamEvent[]);
  const runningGroup = runningStream.find((it) => it.kind === "tool_group");
  assert.ok(runningGroup && runningGroup.kind === "tool_group");

  const runningRender = render(
    <I18nProvider>
      <AgentToolGroupCard item={runningGroup} defaultExpanded={true} />
    </I18nProvider>,
  );
  const runningRowText = runningRender.getByTestId("agent-tool-row-trigger").textContent ?? "";
  assert.ok(runningRowText.includes("空间计算与分析"));
  assert.ok(runningRowText.includes("运行受控 Python 地理计算"));
  assert.ok(!runningRowText.includes("geo_compute"));
  assert.ok(!runningRowText.includes("执行辅助诊断与上下文读取"));
  cleanup();

  // Completed tool_round with geo_compute_output uses script rel_path as subtitle & formats system env cleanly
  const systemOutput: GeoComputeOutput = {
    ...SAMPLE_OUTPUT,
    script: { rel_path: "scripts/insar_coherence_qa.py", sha256: "abcdef1234567890" },
    env_fingerprint: { kind: "system", name: "system", python_version: "3.11.9" },
    artifacts: [],
  };
  const doneStream = classifyStreamEvents([
    {
      seq: 2,
      kind: "tool_round",
      payload: {
        run_id: "agent-run-3",
        call_id: "call-geo-done",
        tool_id: "geo_compute",
        status: "done",
        duration_ms: 820,
        geo_compute_output: systemOutput,
      },
    },
  ] as unknown as AgentStreamEvent[]);
  const doneGroup = doneStream.find((it) => it.kind === "tool_group");
  assert.ok(doneGroup && doneGroup.kind === "tool_group");

  const doneRender = render(
    <I18nProvider>
      <AgentToolGroupCard item={doneGroup} defaultExpanded={true} />
    </I18nProvider>,
  );
  const doneRowText = doneRender.getByTestId("agent-tool-row-trigger").textContent ?? "";
  assert.ok(doneRowText.includes("空间计算与分析"));
  assert.ok(doneRowText.includes("scripts/insar_coherence_qa.py"));
  assert.ok(!doneRowText.includes("geo_compute"));
  assert.ok(!doneRowText.includes("执行辅助诊断与上下文读取"));

  // GeoComputeCard env badge formats "system (Python 3.11.9)", never "system · system"
  const envBadgeText = doneRender.getByTestId("geo-compute-env-badge").textContent?.trim() ?? "";
  assert.equal(envBadgeText, "system (Python 3.11.9)");
  assert.ok(!envBadgeText.includes("system · system"));
  cleanup();

  // GeoComputeCard omits "(Python )" when version is empty
  const emptyVersionRender = render(
    <I18nProvider>
      <GeoComputeCard
        output={{
          ...systemOutput,
          env_fingerprint: { kind: "system", name: "system", python_version: "" },
        }}
      />
    </I18nProvider>,
  );
  assert.equal(emptyVersionRender.getByTestId("geo-compute-env-badge").textContent?.trim(), "system");
  cleanup();

  // GeoLineageDrawer sits above the z-[1001] map expand handle (z-[1200]) and deduplicates system env
  const systemEntry: LineageEntry = {
    ...SAMPLE_ENTRY,
    inputs: [{ alias: "raw_sar", uri: "/data/raw_sar", access: "read_only_mount" }],
    env_fingerprint: { kind: "system", name: "system", python_version: "3.11.9" },
  };
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      computeReadWorkspaceLineage: async () => ({
        workspace_id: "ws-geo",
        entries: [systemEntry],
        total_entries: 1,
        chain_verified: true,
        chain_error: null,
      }),
      computeReadRunManifest: async () => ({
        workspace_id: "ws-geo",
        run_id: "run-geo-01",
        manifest: { run_id: "run-geo-01" },
        lineage_entry: systemEntry,
        chain_verified: true,
        repro_script: "#!/usr/bin/env python3\nprint('ok')\n",
      }),
    },
  } as unknown as DesktopShellBridge);

  const drawerRender = render(
    <I18nProvider>
      <GeoLineageDrawer open={true} workspaceId="ws-geo" initialRunId="run-geo-01" onClose={() => {}} />
    </I18nProvider>,
  );
  const drawerOverlay = drawerRender.getByTestId("geo-lineage-drawer");
  assert.ok(
    drawerOverlay.className.includes("z-[1200]"),
    `GeoLineageDrawer must use z-[1200] to sit above the z-[1001] map handle, got: ${drawerOverlay.className}`,
  );
  await waitFor(() => {
    assert.equal(
      drawerRender.getByTestId("geo-lineage-env-badge").textContent?.trim(),
      "system (Python 3.11.9)",
    );
  });
  const accessBadge = drawerRender.getByTestId("geo-lineage-input-access-badge");
  assert.equal(accessBadge.textContent?.trim(), "只读挂载");
  assert.ok(!(drawerOverlay.textContent ?? "").includes("[read_only_mount]"));
  const runPill = drawerRender.getByRole("button", { name: "run-geo-01" });
  assert.ok(runPill.className.includes("outline-none"));
  assert.ok(runPill.className.includes("focus-visible:ring-1"));
  assert.ok(runPill.className.includes("focus-visible:ring-sp-text-secondary"));
});

test("GeoLineageDrawer uses independent operation generations and never strands busy flags on run switch or reopen", async () => {
  const secondEntry: LineageEntry = {
    ...SAMPLE_ENTRY,
    lineage_entry_id: "lin-02",
    run_id: "run-geo-02",
    script: { rel_path: "scripts/slope.py", sha256: "fedcba0987654321" },
  };

  let resolveVerify1: ((v: { workspace_id: string; verified: boolean; entry_count: number; error: null }) => void) | null = null;
  let resolveVerify2: ((v: { workspace_id: string; verified: boolean; entry_count: number; error: null }) => void) | null = null;
  let verifyCallCount = 0;
  let resolveExport1:
    | ((v: {
        workspace_id: string;
        run_id: string;
        filename: string;
        python_script: string;
        script_sha256: string;
        embedded_source: boolean;
      }) => void)
    | null = null;

  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      computeReadWorkspaceLineage: async () => ({
        workspace_id: "ws-geo",
        entries: [SAMPLE_ENTRY, secondEntry],
        total_entries: 2,
        chain_verified: true,
        chain_error: null,
      }),
      computeReadRunManifest: async (_wsId, runId) => ({
        workspace_id: "ws-geo",
        run_id: runId,
        manifest: { run_id: runId },
        lineage_entry: runId === "run-geo-02" ? secondEntry : SAMPLE_ENTRY,
        chain_verified: true,
        repro_script: `#!/usr/bin/env python3\nprint('manifest ${runId}')\n`,
      }),
      computeVerifyLineageChain: async () => {
        verifyCallCount += 1;
        if (verifyCallCount === 1) {
          return new Promise((resolve) => {
            resolveVerify1 = resolve;
          });
        }
        return new Promise((resolve) => {
          resolveVerify2 = resolve;
        });
      },
      computeExportReproScript: async (_wsId, runId) => {
        if (runId === "run-geo-01") {
          return new Promise((resolve) => {
            resolveExport1 = resolve;
          });
        }
        return {
          workspace_id: "ws-geo",
          run_id: runId,
          filename: `repro_${runId}.py`,
          python_script: `#!/usr/bin/env python3\nprint('exported ${runId}')\n`,
          script_sha256: "fedcba0987654321",
          embedded_source: true,
        };
      },
    },
  } as unknown as DesktopShellBridge);

  const { getByTestId, getByRole, rerender } = render(
    <I18nProvider>
      <GeoLineageDrawer open={true} workspaceId="ws-geo" initialRunId="run-geo-01" onClose={() => {}} />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.match(getByTestId("geo-lineage-repro-code").textContent ?? "", /manifest run-geo-01/);
  });

  // 1. Start chain verification AND run-01 export, then switch to run-geo-02 before either resolves
  const verifyBtn = getByTestId("geo-lineage-verify-btn") as HTMLButtonElement;
  const exportBtn = getByTestId("geo-lineage-export-repro-btn") as HTMLButtonElement;
  fireEvent.click(verifyBtn);
  fireEvent.click(exportBtn);
  assert.equal(verifyBtn.disabled, true);
  assert.equal(exportBtn.disabled, true);

  fireEvent.click(getByRole("button", { name: "run-geo-02" }));

  // Switching run immediately supersedes run-scoped export (button re-enabled) and loads run-geo-02
  await waitFor(() => {
    assert.match(getByTestId("geo-lineage-repro-code").textContent ?? "", /manifest run-geo-02/);
    assert.equal((getByTestId("geo-lineage-export-repro-btn") as HTMLButtonElement).disabled, false);
  });

  // Resolving stale run-01 export must NOT overwrite run-geo-02 script
  assert.ok(resolveExport1);
  resolveExport1!({
    workspace_id: "ws-geo",
    run_id: "run-geo-01",
    filename: "repro_run-geo-01.py",
    python_script: "#!/usr/bin/env python3\nprint('STALE run-geo-01')\n",
    script_sha256: "abcdef1234567890",
    embedded_source: true,
  });
  await Promise.resolve();
  assert.match(getByTestId("geo-lineage-repro-code").textContent ?? "", /manifest run-geo-02/);

  // Resolving verification after run switch MUST clear verifying and re-enable verify button
  assert.ok(resolveVerify1);
  resolveVerify1!({ workspace_id: "ws-geo", verified: true, entry_count: 2, error: null });
  await waitFor(() => {
    assert.equal((getByTestId("geo-lineage-verify-btn") as HTMLButtonElement).disabled, false);
  });

  // 2. Start a second verification, then close and reopen the drawer before it resolves:
  //    reopened drawer must reset verifying cleanly and keep the button functional
  fireEvent.click(getByTestId("geo-lineage-verify-btn"));
  assert.equal((getByTestId("geo-lineage-verify-btn") as HTMLButtonElement).disabled, true);

  rerender(
    <I18nProvider>
      <GeoLineageDrawer open={false} workspaceId="ws-geo" initialRunId="run-geo-02" onClose={() => {}} />
    </I18nProvider>,
  );
  rerender(
    <I18nProvider>
      <GeoLineageDrawer open={true} workspaceId="ws-geo" initialRunId="run-geo-02" onClose={() => {}} />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.equal((getByTestId("geo-lineage-verify-btn") as HTMLButtonElement).disabled, false);
  });

  // Settling the superseded verification from before close must not break state
  assert.ok(resolveVerify2);
  resolveVerify2!({ workspace_id: "ws-geo", verified: false, entry_count: 2, error: null });
  await Promise.resolve();
  assert.match(getByTestId("geo-lineage-chain-badge").textContent ?? "", /Verified|已验证|検証済み/i);
});

test("GeoLineageDrawer exports PROV-O / STAC lineage bundle with path feedback and copy/open-folder affordances", async () => {
  const exportedCalls: Array<{ workspaceId: string; runId: string | null }> = [];
  const revealedDirs: string[] = [];
  let copiedText = "";
  const originalClipboard = navigator.clipboard;
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        copiedText = text;
      },
    },
  });

  const entry = {
    ...SAMPLE_ENTRY,
    workspace_id: "ws-bundle",
    lineage_entry_id: "lin-bundle-01",
    run_id: "run-bundle-01",
  };
  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      revealLocalDirectory: async (path: string) => {
        revealedDirs.push(path);
        return { ok: true };
      },
    },
    agent: {
      computeReadWorkspaceLineage: async () => ({
        workspace_id: "ws-bundle",
        entries: [entry],
        total_entries: 1,
        chain_verified: true,
        chain_error: null,
      }),
      computeReadRunManifest: async (_ws: string, runId: string) => ({
        workspace_id: "ws-bundle",
        run_id: runId,
        manifest: { run_id: runId },
        lineage_entry: entry,
        chain_verified: true,
        repro_script: "#!/usr/bin/env python3\nprint('ok')\n",
      }),
      computeExportLineageBundle: async (workspaceId: string, runId?: string | null) => {
        exportedCalls.push({ workspaceId, runId: runId ?? null });
        return {
          ok: true,
          cancelled: false,
          workspace_id: workspaceId,
          run_id: runId ?? null,
          out_dir: "/exports/eostage-lineage-ws-bundle",
          prov_jsonld_path: "/exports/eostage-lineage-ws-bundle/provenance/prov.jsonld",
          stac_processing_path: "/exports/eostage-lineage-ws-bundle/provenance/stac_processing.json",
          repro_manifest_path: "/exports/eostage-lineage-ws-bundle/repro_manifest.json",
          mounts_example_path: "/exports/eostage-lineage-ws-bundle/mounts.example.json",
          reproduce_py_path: "/exports/eostage-lineage-ws-bundle/reproduce.py",
          reproduce_sh_path: "/exports/eostage-lineage-ws-bundle/reproduce.sh",
          copied_scripts: ["scripts/slope.py"],
          entry_count: 1,
        };
      },
    },
  } as unknown as DesktopShellBridge);

  try {
    const { container, getByTestId } = render(
      <I18nProvider>
        <GeoLineageDrawer
          open={true}
          workspaceId="ws-bundle"
          initialRunId="run-bundle-01"
          onClose={() => {}}
        />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(getByTestId("geo-lineage-export-bundle-btn"));
    });

    fireEvent.click(getByTestId("geo-lineage-export-bundle-btn"));

    await waitFor(() => {
      const notice = getByTestId("geo-lineage-bundle-notice");
      assert.match(notice.textContent ?? "", /eostage-lineage-ws-bundle/);
      assert.match(notice.textContent ?? "", /1/);
    });
    assert.deepEqual(exportedCalls, [{ workspaceId: "ws-bundle", runId: null }]);
    assert.equal(container.querySelectorAll("a[download]").length, 0);

    fireEvent.click(getByTestId("geo-lineage-bundle-copy-path-btn"));
    await waitFor(() => {
      assert.equal(copiedText, "/exports/eostage-lineage-ws-bundle");
    });

    fireEvent.click(getByTestId("geo-lineage-bundle-open-folder-btn"));
    await waitFor(() => {
      assert.deepEqual(revealedDirs, ["/exports/eostage-lineage-ws-bundle"]);
    });
  } finally {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: originalClipboard,
    });
  }
});

test("GeoLineageDrawer renders workspace-level bundle export outside single-run card and shows dedicated localized export/open-folder errors", async () => {
  // 1. Empty workspace (no selectedRunId): export button is still visible in workspace banner, disabled when 0 entries
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      computeReadWorkspaceLineage: async () => ({
        workspace_id: "ws-empty",
        entries: [],
        total_entries: 0,
        chain_verified: true,
        chain_error: null,
      }),
    },
  } as unknown as DesktopShellBridge);

  setCurrentLocale("en");
  const emptyRender = render(
    <I18nProvider>
      <GeoLineageDrawer open={true} workspaceId="ws-empty" onClose={() => {}} />
    </I18nProvider>,
  );

  await waitFor(() => {
    const btn = emptyRender.getByTestId("geo-lineage-export-bundle-btn") as HTMLButtonElement;
    assert.equal(btn.disabled, true);
  });
  assert.equal(emptyRender.queryByTestId("geo-lineage-export-repro-btn"), null);
  cleanup();

  // 2. Bundle export failure uses dedicated bundleExportError copy (never failClosedError)
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      computeReadWorkspaceLineage: async () => ({
        workspace_id: "ws-err",
        entries: [SAMPLE_ENTRY],
        total_entries: 1,
        chain_verified: true,
        chain_error: null,
      }),
      computeReadRunManifest: async () => ({
        workspace_id: "ws-err",
        run_id: "run-geo-01",
        manifest: { run_id: "run-geo-01" },
        lineage_entry: SAMPLE_ENTRY,
        chain_verified: true,
        repro_script: "#!/usr/bin/env python3\nprint('ok')\n",
      }),
      computeExportLineageBundle: async () => {
        throw new Error("Permission denied on export root");
      },
    },
  } as unknown as DesktopShellBridge);

  const exportErrRender = render(
    <I18nProvider>
      <GeoLineageDrawer open={true} workspaceId="ws-err" initialRunId="run-geo-01" onClose={() => {}} />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.equal(
      (exportErrRender.getByTestId("geo-lineage-export-bundle-btn") as HTMLButtonElement).disabled,
      false,
    );
  });
  fireEvent.click(exportErrRender.getByTestId("geo-lineage-export-bundle-btn"));
  await waitFor(() => {
    const errText = exportErrRender.getByTestId("geo-lineage-error").textContent ?? "";
    assert.match(
      errText,
      /导出 PROV-O \/ STAC 包失败：|Failed to export PROV-O \/ STAC bundle:|PROV-O \/ STAC バンドルのエクスポートに失敗しました：/,
    );
    assert.match(errText, /Permission denied on export root/);
    assert.ok(!errText.includes("谱系或复现脚本读取失败"));
    assert.ok(!errText.includes("Failed to read lineage"));
  });
  cleanup();

  // 3. Open-folder failure uses dedicated bundleOpenFolderError copy
  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      revealLocalDirectory: async () => ({
        ok: false,
        error: "V3_LOCAL_DIRECTORY_ROOT_DENIED",
      }),
    },
    agent: {
      computeReadWorkspaceLineage: async () => ({
        workspace_id: "ws-open-err",
        entries: [SAMPLE_ENTRY],
        total_entries: 1,
        chain_verified: true,
        chain_error: null,
      }),
      computeReadRunManifest: async () => ({
        workspace_id: "ws-open-err",
        run_id: "run-geo-01",
        manifest: { run_id: "run-geo-01" },
        lineage_entry: SAMPLE_ENTRY,
        chain_verified: true,
        repro_script: "#!/usr/bin/env python3\nprint('ok')\n",
      }),
      computeExportLineageBundle: async () => ({
        ok: true,
        cancelled: false,
        workspace_id: "ws-open-err",
        run_id: null,
        out_dir: "/exports/eostage-lineage-ws-open-err",
        prov_jsonld_path: "/exports/eostage-lineage-ws-open-err/provenance/prov.jsonld",
        stac_processing_path: "/exports/eostage-lineage-ws-open-err/provenance/stac_processing.json",
        repro_manifest_path: "/exports/eostage-lineage-ws-open-err/repro_manifest.json",
        mounts_example_path: "/exports/eostage-lineage-ws-open-err/mounts.example.json",
        reproduce_py_path: "/exports/eostage-lineage-ws-open-err/reproduce.py",
        reproduce_sh_path: "/exports/eostage-lineage-ws-open-err/reproduce.sh",
        copied_scripts: [],
        entry_count: 1,
      }),
    },
  } as unknown as DesktopShellBridge);

  const openErrRender = render(
    <I18nProvider>
      <GeoLineageDrawer open={true} workspaceId="ws-open-err" initialRunId="run-geo-01" onClose={() => {}} />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.equal(
      (openErrRender.getByTestId("geo-lineage-export-bundle-btn") as HTMLButtonElement).disabled,
      false,
    );
  });
  fireEvent.click(openErrRender.getByTestId("geo-lineage-export-bundle-btn"));
  await waitFor(() => {
    assert.ok(openErrRender.getByTestId("geo-lineage-bundle-open-folder-btn"));
  });
  fireEvent.click(openErrRender.getByTestId("geo-lineage-bundle-open-folder-btn"));
  await waitFor(() => {
    const errText = openErrRender.getByTestId("geo-lineage-error").textContent ?? "";
    assert.match(
      errText,
      /打开导出目录失败：|Failed to open export folder:|エクスポートフォルダを開けませんでした：/,
    );
    assert.match(errText, /V3_LOCAL_DIRECTORY_ROOT_DENIED/);
    assert.ok(!errText.includes("谱系或复现脚本读取失败"));
    assert.ok(!errText.includes("Failed to read lineage"));
  });
});

test("GeoComputeCard renders Open in Code Runner button and forwards output cleanly", () => {
  let opened: GeoComputeOutput | null = null;
  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <GeoComputeCard
        output={SAMPLE_OUTPUT}
        onOpenInCodeRunner={(out) => {
          opened = out;
        }}
      />
    </I18nProvider>,
  );

  const btn = view.getByTestId("geo-compute-open-in-code-runner-btn");
  assert.match(btn.textContent ?? "", /在代码面板中打开/);
  fireEvent.click(btn);
  assert.ok(opened !== null);
  assert.equal((opened as GeoComputeOutput).script.rel_path, SAMPLE_OUTPUT.script.rel_path);
});
