import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { I18nProvider } from "../../i18n";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";

if (typeof window !== "undefined") {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
  if (typeof window.requestAnimationFrame === "undefined") {
    window.requestAnimationFrame = (fn) => setTimeout(() => fn(Date.now()), 16) as any;
  }
  if (typeof window.cancelAnimationFrame === "undefined") {
    window.cancelAnimationFrame = (id) => clearTimeout(id as any);
  }
}

const scopedSource = (url: string) =>
  `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;

const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (
      specifier === "react-leaflet" ||
      specifier === "@/components/map/leafletBindings" ||
      specifier.includes("leafletBindings")
    ) {
      return {
        url: new URL("../../../tests/reactLeafletBoundaryStub.tsx", import.meta.url).href,
        shortCircuit: true,
      };
    }
    if (specifier === "leaflet") {
      return {
        url: new URL("../../../tests/leafletBoundaryStub.ts", import.meta.url).href,
        shortCircuit: true,
      };
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (
      url.endsWith("/DesktopAgentWorkbench.tsx") ||
      url.endsWith("/WorkbenchMap.tsx") ||
      url.endsWith("/reactLeafletBoundaryStub.tsx") ||
      url.endsWith("/leafletBoundaryStub.ts")
    ) {
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(scopedSource(url), {
          loader: url.endsWith(".ts") ? "ts" : "tsx",
          format: "esm",
          jsx: "automatic",
        }).code,
      };
    }
    return nextLoad(url, context);
  },
});

const { DesktopAgentWorkbench } = await import("./DesktopAgentWorkbench");
hooks.deregister();

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  try {
    window.localStorage.removeItem("eostage.agent.workspaceTabs.v1");
  } catch {
    // ignore
  }
});

function makeAgentBridge(events: any[] = []): DesktopAgentBridge {
  return {
    sessionsList: async () => [
      {
        session_id: "sess-tabs",
        title: "工作区标签测试",
        created_at: "2026-10-01T00:00:00Z",
        updated_at: "2026-10-01T00:00:00Z",
        run_ids: [],
      },
    ],
    sessionsCreate: async () => ({
      session_id: "sess-tabs",
      title: "工作区标签测试",
      created_at: "2026-10-01T00:00:00Z",
      updated_at: "2026-10-01T00:00:00Z",
      run_ids: [],
    }),
    runsList: async () => [],
    streamPoll: async () => ({ cursor: events.length, events }),
    sessionWork: async () => [],
    channelsGet: async () => [
      {
        id: "official",
        protocol: "openai_chat",
        base_url: "https://example.invalid",
        model: "glm-5.3-flash",
        models: [{ id: "glm-5.3-flash", label: "glm-5.3-flash", reasoning_modes: [] }],
        key_ready: true,
        is_default: true,
      },
    ],
    permissionModeGet: async () => ({
      effective: "auto_approve",
      session_override: null,
      global_default: "auto_approve",
    }),
    activityStatus: async () => ({
      busy: false,
      active_runs: 0,
      queued_tasks: 0,
      running_tasks: 0,
      pausing_tasks: 0,
    }),
  } as unknown as DesktopAgentBridge;
}

test("workspace tabs: new-tab starter opens files/browser tabs and keeps the map alive", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({ ...base, agent: makeAgentBridge() });
  const view = render(
    <I18nProvider>
      <DesktopAgentWorkbench openSessionId="sess-tabs" panelOpen={true} />
    </I18nProvider>,
  );

  const mapBody = await waitFor(() => view.getByTestId("agent-map-tab-body"));
  assert.equal(mapBody.classList.contains("hidden"), false, "map visible by default");

  // New-tab button opens the starter page (with the Open entries).
  fireEvent.click(view.getByTestId("agent-workspace-new-tab"));
  const starter = await waitFor(() => view.getByTestId("agent-workspace-tab-starter"));
  assert.ok(starter);
  assert.ok(view.getByTestId("agent-workspace-open-files"));
  assert.ok(view.getByTestId("agent-workspace-open-browser"));
  assert.ok(!view.queryByTestId("agent-workspace-open-sidebar-chat"));

  // While the starter is open, the map body stays mounted (keep-alive) but hidden.
  assert.ok(view.getByTestId("agent-map-tab-body").classList.contains("hidden"));

  // Open a files tab: panel renders, map body stays mounted.
  fireEvent.click(view.getByTestId("agent-workspace-open-files"));
  await waitFor(() => assert.ok(view.getByTestId("agent-workspace-files-panel")));
  assert.ok(view.getByTestId("agent-map-tab-body").classList.contains("hidden"), "map kept mounted and hidden");
  assert.ok(view.getByTestId("agent-extra-tab-files-1"));
  assert.equal(view.getByTestId("agent-extra-tab-files-1").getAttribute("data-active"), "true");
  const pillNav = view.getByTestId("agent-adaptive-pill-nav");
  assert.equal(pillNav.getAttribute("data-inactive"), "true");

  // Switch back to the map via the core pill tab: files panel unmounts, map visible again.
  fireEvent.click(view.getByTestId("agent-panel-tab-map"));
  await waitFor(() => assert.equal(view.queryByTestId("agent-workspace-files-panel"), null));
  assert.equal(view.getByTestId("agent-map-tab-body").classList.contains("hidden"), false);
  assert.equal(view.getByTestId("agent-adaptive-pill-nav").getAttribute("data-inactive"), "false");
  // The extra tab is still in the strip and can be reopened.
  fireEvent.click(view.getByTestId("agent-extra-tab-open-files-1"));
  await waitFor(() => assert.ok(view.getByTestId("agent-workspace-files-panel")));
  // Close the extra tab from its strip chip: back to the core tab.
  fireEvent.click(view.getByTestId("agent-extra-tab-close-files-1"));
  await waitFor(() => assert.equal(view.queryByTestId("agent-extra-tab-files-1"), null));
  assert.equal(view.getByTestId("agent-map-tab-body").classList.contains("hidden"), false);
});

test("workspace tabs: browser tab lists verified web sources and opens URLs externally", async () => {
  const opened: string[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  const baseApplication = base.application as any;
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...baseApplication,
      openExternalUrl: async (url: string) => {
        opened.push(url);
        return { ok: true, url };
      },
    },
    agent: makeAgentBridge([
      {
        seq: 1,
        kind: "tool_round",
        payload: {
          run_id: "run-1",
          call_id: "call-w1",
          tool_id: "web_search",
          status: "done",
          web_sources: [
            {
              source_id: "S1",
              url: "https://science.nasa.gov/mission/nisar/",
              domain: "science.nasa.gov",
              title: "NISAR Mission Overview",
              provider: "tavily",
              fetched: true,
              cited: true,
            },
          ],
        },
      },
    ]),
  } as any);
  const view = render(
    <I18nProvider>
      <DesktopAgentWorkbench openSessionId="sess-tabs" panelOpen={true} />
    </I18nProvider>,
  );
  await waitFor(() => assert.ok(view.getByTestId("agent-workspace-new-tab")));
  fireEvent.click(view.getByTestId("agent-workspace-new-tab"));
  fireEvent.click(view.getByTestId("agent-workspace-open-browser"));
  await waitFor(() => assert.ok(view.getByTestId("agent-workspace-browser-panel")));
  const source = await waitFor(() => view.getByTestId("agent-workspace-source-S1"));
  assert.ok(source.textContent?.includes("NISAR Mission Overview"));

  // Clicking a source calls openExternalUrl and records the tab's URL.
  fireEvent.click(source);
  await waitFor(() => assert.deepEqual(opened, ["https://science.nasa.gov/mission/nisar/"]));
  const goButton = view.getByTestId("agent-workspace-browser-go") as HTMLButtonElement;
  await waitFor(() => assert.equal(goButton.disabled, false, "go button re-enabled after open"));

  // Manual address: invalid value shows an error; valid URL opens after normalisation.
  const address = view.getByTestId("agent-workspace-browser-address") as HTMLInputElement;
  fireEvent.change(address, { target: { value: "not a url" } });
  fireEvent.click(goButton);
  await waitFor(() => assert.ok(view.getByTestId("agent-workspace-browser-error")));

  fireEvent.change(address, { target: { value: "example.com/page" } });
  fireEvent.click(goButton);
  await waitFor(() => assert.equal(opened.length, 2));
  assert.equal(opened[1], "https://example.com/page");
});

test("workspace tabs: persisted extra tabs restore on mount without paths", async () => {
  window.localStorage.setItem(
    "eostage.agent.workspaceTabs.v1",
    JSON.stringify([{ id: "files-1", kind: "files", title: "报告.md", createdAt: 1, path: "C:/secret/report.md" }]),
  );
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({ ...base, agent: makeAgentBridge() });
  const view = render(
    <I18nProvider>
      <DesktopAgentWorkbench openSessionId="sess-tabs" panelOpen={true} />
    </I18nProvider>,
  );
  const chip = await waitFor(() => view.getByTestId("agent-extra-tab-files-1"));
  assert.ok(chip.textContent?.includes("报告.md"));
  // Restored tab is not active and has no stored path: opening it shows the empty files prompt.
  fireEvent.click(view.getByTestId("agent-extra-tab-open-files-1"));
  await waitFor(() => assert.ok(view.getByTestId("agent-workspace-files-panel")));
  assert.equal(view.queryByTestId("agent-workspace-files-text-preview"), null);
  assert.equal(view.queryByTestId("agent-workspace-files-open-external"), null);
});
test("workspace tabs: files tab previews exported text via bridge and picked images via host picker", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  const baseApplication = base.application as any;
  const previewCalls: string[] = [];
  const imageCalls: string[] = [];
  const pickCalls: Array<{ title: string; filters: string[] }> = [];
  const pngBase64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/p9sAAAAASUVORK5CYII=";
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...baseApplication,
      pickLocalFiles: async (title: string, filters: string[]) => {
        pickCalls.push({ title, filters });
        return { ok: true, path: "/tmp/picked.png", paths: ["/tmp/picked.png"] };
      },
      readLocalFilePreview: async (path: string) => {
        previewCalls.push(path);
        return { ok: true, path, content: "# Report\n\nBody line", truncated: false, size_bytes: 23 };
      },
      readLocalFileImage: async (path: string) => {
        imageCalls.push(path);
        return { ok: true, path, mime_type: "image/png", data_base64: pngBase64, size_bytes: 70 };
      },
    },
    agent: makeAgentBridge([
      {
        seq: 1,
        kind: "tool_round",
        payload: {
          run_id: "run-1",
          call_id: "call-export-1",
          tool_id: "export_local_table",
          status: "done",
          export_card: {
            path: "/tmp/outputs/report.md",
            filename: "report.md",
            format: "md",
            row_count: null,
            feature_count: null,
            size_bytes: 23,
            renamed_from_existing: false,
          },
        },
      },
      {
        seq: 2,
        kind: "conclusion",
        payload: { run_id: "run-1", text: "报告已导出。", claims: [] },
      },
    ]),
  } as any);
  const view = render(
    <I18nProvider>
      <DesktopAgentWorkbench openSessionId="sess-tabs" panelOpen={true} />
    </I18nProvider>,
  );
  await waitFor(() => assert.ok(view.getByTestId("agent-workspace-new-tab")));

  // Starter lists the session artifact as a recent file; clicking it opens a files tab.
  fireEvent.click(view.getByTestId("agent-workspace-new-tab"));
  const recent = await waitFor(() => view.getByTestId("agent-workspace-recent-report.md"));
  fireEvent.click(recent);
  await waitFor(() => assert.ok(view.getByTestId("agent-workspace-files-text-preview")));
  assert.deepEqual(previewCalls, ["/tmp/outputs/report.md"]);
  const previewText = view.getByTestId("agent-workspace-files-text-preview").textContent || "";
  assert.ok(previewText.includes("Body line"), previewText);
  assert.ok((view.getByTestId("agent-extra-tab-files-1").textContent || "").includes("report.md"));

  // Pick an image through the host-owned picker: image preview loads as a data URL.
  fireEvent.click(view.getByTestId("agent-workspace-files-pick"));
  await waitFor(() => assert.ok(view.getByTestId("agent-workspace-files-image-preview")));
  assert.equal(pickCalls.length, 1);
  assert.deepEqual(imageCalls, ["/tmp/picked.png"]);
  const img = view.getByTestId("agent-workspace-files-image-preview").querySelector("img") as HTMLImageElement;
  assert.ok(img.src.startsWith("data:image/png;base64,"));
  // Tab title was updated to the picked filename.
  assert.ok((view.getByTestId("agent-extra-tab-files-1").textContent || "").includes("picked.png"));
});
