import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { act } from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { I18nProvider } from "../../../i18n";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../../test-utils/workbenchDesktopBridge";
import {
  classifyStreamEvents,
  type StreamConclusionItem,
  type StreamToolGroupItem,
} from "@/shell/api/agentStreamLogic";
import type {
  AgentWebSearchSettingsSave,
  AgentWebSearchSettingsView,
} from "@/shell/api/agentBridgeTypes";
import { resolveAgentToolDisplayName } from "@/shell/api/agentLogic";
import { AgentWebSearchSettingsTab } from "@/shell/components/settings/AgentWebSearchSettingsTab";
import { AgentConclusionCard } from "../AgentConclusionCard";
import { AgentToolGroupCard } from "../AgentToolGroupCard";

if (typeof window !== "undefined") {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
});

test("AgentWebSearchSettingsTab manages provider, masked key, searxng, toggle, and connection test", async () => {
  let state: AgentWebSearchSettingsView = {
    enabled: true,
    provider: "auto",
    searxng_url: "",
    allow_local_searxng: false,
    api_keys_ready: {
      tavily: false,
      exa: false,
      serper: false,
      brave: false,
    },
  };
  const savedPayloads: AgentWebSearchSettingsSave[] = [];

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    agent: {
      ...base.agent,
      webSearchSettingsGet: async () => ({
        ...state,
        api_keys_ready: { ...state.api_keys_ready },
      }),
      webSearchSettingsSave: async (payload) => {
        savedPayloads.push(payload);
        const nextReady = { ...state.api_keys_ready };
        for (const [k, v] of Object.entries(payload.api_keys ?? {})) {
          if (k === "tavily" || k === "exa" || k === "serper" || k === "brave") {
            nextReady[k] = Boolean(v && v.trim().length > 0);
          }
        }
        state = {
          enabled: payload.enabled,
          provider: payload.provider,
          searxng_url: payload.searxng_url,
          allow_local_searxng: payload.allow_local_searxng,
          api_keys_ready: nextReady,
        };
        return { ...state, api_keys_ready: { ...state.api_keys_ready } };
      },
      webSearchTest: async () => ({
        ok: true,
        provider: state.provider === "auto" ? "tavily" : state.provider,
        result_count: 4,
        latency_ms: 145,
        message: "Connected",
      }),
    },
  });

  const view = render(
    <I18nProvider>
      <AgentWebSearchSettingsTab />
    </I18nProvider>
  );

  await waitFor(() => {
    assert.equal(view.getByTestId("web-search-enabled-badge").textContent?.includes("已启用"), true);
  });

  // Switch to Tavily and store a BYOK key
  fireEvent.click(view.getByTestId("web-search-provider-tavily"));
  const keyInput = view.getByTestId("web-search-api-key-input") as HTMLInputElement;
  fireEvent.change(keyInput, { target: { value: "tvly-fixture-token" } });
  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-save-btn"));
  });

  await waitFor(() => {
    assert.equal(
      view.getByTestId("web-search-key-status").textContent?.includes("已安全保存"),
      true
    );
  });
  assert.equal(savedPayloads.at(-1)?.provider, "tavily");
  assert.equal(savedPayloads.at(-1)?.api_keys?.tavily, "tvly-fixture-token");

  // Run connectivity test and verify inline feedback
  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-test-btn"));
  });
  await waitFor(() => {
    const statusText = view.getByTestId("web-search-status-banner").textContent ?? "";
    assert.ok(statusText.includes("tavily") && statusText.includes("145"), statusText);
  });

  // Switch to SearXNG and enable local opt-in, then disable web search toggle
  fireEvent.click(view.getByTestId("web-search-provider-searxng"));
  fireEvent.change(view.getByTestId("web-search-searxng-url-input"), {
    target: { value: "http://127.0.0.1:8080" },
  });
  fireEvent.click(view.getByTestId("web-search-allow-local-searxng"));
  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-enable-toggle"));
  });

  await waitFor(() => {
    assert.equal(
      view.getByTestId("web-search-enabled-badge").textContent?.includes("已停用"),
      true
    );
  });
  assert.equal(savedPayloads.at(-1)?.provider, "searxng");
  assert.equal(savedPayloads.at(-1)?.allow_local_searxng, true);
  assert.equal(savedPayloads.at(-1)?.enabled, false);
});

test("Agent conclusion and tool group render verified SourceLedger citations and open via external browser", async () => {
  const openedUrls: string[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      openExternalUrl: async (url: string) => {
        openedUrls.push(url);
        return { ok: true, url };
      },
    },
  });

  const classified = classifyStreamEvents([
    {
      sequence: 1,
      previous_sha256: "0",
      sha256: "1",
      kind: "tool_round",
      payload: {
        run_id: "run-web-1",
        call_id: "call-ws",
        tool_id: "web_search",
        status: "done",
        target_label: "NISAR mission",
        output_summary: "Found 2 sources",
        web_sources: [
          {
            source_id: "S1",
            url: "https://nisar.jpl.nasa.gov/mission/",
            domain: "nisar.jpl.nasa.gov",
            title: "NISAR Official Mission",
            provider: "tavily",
            fetched: true,
            cited: false,
          },
          {
            source_id: "BAD",
            url: "javascript:alert(1)",
            domain: "evil",
            title: "Blocked scheme",
            provider: "tavily",
          },
        ],
      },
    },
    {
      sequence: 2,
      previous_sha256: "1",
      sha256: "2",
      kind: "conclusion",
      payload: {
        run_id: "run-web-1",
        text: "NISAR uses a 12-day repeat cycle [S1]. See [Mission Page](https://science.nasa.gov/mission/nisar/).",
        claims: [],
        reasoning_off_refused: false,
        web_sources: [
          {
            source_id: "S1",
            url: "https://nisar.jpl.nasa.gov/mission/",
            domain: "nisar.jpl.nasa.gov",
            title: "NISAR Official Mission",
            provider: "tavily",
            fetched: true,
            cited: true,
          },
          {
            source_id: "S2",
            url: "https://asf.alaska.edu/datasets/sar/",
            domain: "asf.alaska.edu",
            title: "ASF Datasets",
            provider: "duckduckgo",
            fetched: false,
            cited: false,
          },
        ],
      },
    },
  ]);

  const toolGroup = classified.find((i): i is StreamToolGroupItem => i.kind === "tool_group")!;
  const conclusion = classified.find((i): i is StreamConclusionItem => i.kind === "conclusion")!;
  assert.equal(toolGroup.rounds[0].web_sources?.length, 1); // javascript: URL filtered out
  assert.equal(conclusion.web_sources?.length, 2);

  assert.equal(resolveAgentToolDisplayName("web_search"), "受控联网检索");
  assert.equal(resolveAgentToolDisplayName("web_fetch"), "安全读取公开网页");

  const view = render(
    <I18nProvider>
      <div>
        <AgentToolGroupCard item={toolGroup} />
        <AgentConclusionCard item={conclusion} showActionBar={false} />
      </div>
    </I18nProvider>
  );

  // SourceLedger pill is collapsed by default and surfaces ONLY read/cited S1 (unread & uncited S2 omitted)
  const pillToggle = view.getByTestId("agent-web-sources-toggle");
  assert.equal(pillToggle.getAttribute("aria-expanded"), "false");
  assert.ok(pillToggle.textContent?.includes("已参考 1 条来源"));
  assert.ok(view.queryByTestId("agent-web-sources-list") === null);

  // Inline [S1] citation badge opens the external URL directly
  const inlineBadge = view.getByTestId("inline-web-citation-S1");
  fireEvent.click(inlineBadge);
  assert.deepEqual(openedUrls, ["https://nisar.jpl.nasa.gov/mission/"]);

  // Expanding the pill shows S1 with 已读全文 badge and excludes unread/uncited S2
  fireEvent.click(pillToggle);
  assert.equal(pillToggle.getAttribute("aria-expanded"), "true");
  const s1Btn = view.getByTestId("verified-web-source-S1");
  assert.ok(view.queryByTestId("verified-web-source-S2") === null);
  assert.equal(s1Btn.getAttribute("data-cited"), "true");
  assert.ok(s1Btn.textContent?.includes("已读全文"));

  fireEvent.click(s1Btn);
  assert.deepEqual(openedUrls, [
    "https://nisar.jpl.nasa.gov/mission/",
    "https://nisar.jpl.nasa.gov/mission/",
  ]);

  // Markdown external link in conclusion also routes through openExternalUrl
  const mdLink = view.getByText("Mission Page");
  fireEvent.click(mdLink);
  assert.deepEqual(openedUrls, [
    "https://nisar.jpl.nasa.gov/mission/",
    "https://nisar.jpl.nasa.gov/mission/",
    "https://science.nasa.gov/mission/nisar/",
  ]);
});

test("AgentWebSearchSettingsTab defaults to minimalist progressive disclosure in auto mode and validates SearXNG URL on blur", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  let savedCount = 0;
  registerTestDesktopShellBridge({
    ...base,
    agent: {
      ...base.agent,
      webSearchSettingsGet: async () => ({
        enabled: true,
        provider: "auto",
        searxng_url: "",
        allow_local_searxng: false,
        api_keys_ready: {
          tavily: true,
          exa: false,
          serper: false,
          brave: false,
        },
      }),
      webSearchSettingsSave: async (payload) => {
        savedCount += 1;
        return {
          enabled: payload.enabled,
          provider: payload.provider,
          searxng_url: payload.searxng_url,
          allow_local_searxng: payload.allow_local_searxng,
          api_keys_ready: {
            tavily: true,
            exa: false,
            serper: false,
            brave: false,
          },
        };
      },
    },
  });

  const view = render(
    <I18nProvider>
      <AgentWebSearchSettingsTab />
    </I18nProvider>
  );

  const advToggle = await waitFor(() => view.getByTestId("web-search-advanced-toggle"));
  assert.equal(advToggle.getAttribute("aria-expanded"), "false");
  assert.ok(advToggle.textContent?.includes("已配置 1 项"));
  assert.ok(view.queryByTestId("web-search-api-key-input") === null);
  assert.ok(view.queryByTestId("web-search-searxng-url-input") === null);

  // Expand progressive disclosure in auto mode
  fireEvent.click(advToggle);
  assert.equal(advToggle.getAttribute("aria-expanded"), "true");
  assert.ok(view.getByTestId("web-search-api-key-input") !== null);
  const urlInput = view.getByTestId("web-search-searxng-url-input") as HTMLInputElement;

  // Invalid URL shows inline error on blur and blocks save
  fireEvent.change(urlInput, { target: { value: "not-a-valid-url" } });
  fireEvent.blur(urlInput);
  assert.ok(view.getByTestId("web-search-searxng-url-error") !== null);
  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-save-btn"));
  });
  assert.equal(savedCount, 0);

  // Fixing URL clears error and saves cleanly
  fireEvent.change(urlInput, { target: { value: "https://searx.example.org" } });
  assert.ok(view.queryByTestId("web-search-searxng-url-error") === null);
  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-save-btn"));
  });
  assert.equal(savedCount, 1);
});

test("AgentWebSearchSettingsTab aborts test connection when settings save fails", async () => {
  let testCalls = 0;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    agent: {
      ...base.agent,
      webSearchSettingsGet: async () => ({
        enabled: true,
        provider: "searxng",
        searxng_url: "https://searx.example.org",
        allow_local_searxng: false,
        api_keys_ready: {
          tavily: false,
          exa: false,
          serper: false,
          brave: false,
        },
      }),
      webSearchSettingsSave: async () => {
        throw new Error("SearXNG URL invalid: localhost blocked");
      },
      webSearchTest: async () => {
        testCalls += 1;
        return {
          ok: true,
          provider: "searxng",
          result_count: 1,
          latency_ms: 10,
          message: "Connected",
        };
      },
    },
  });

  const view = render(
    <I18nProvider>
      <AgentWebSearchSettingsTab />
    </I18nProvider>
  );

  await waitFor(() => {
    assert.equal(view.getByTestId("web-search-searxng-url-input") !== null, true);
  });

  fireEvent.change(view.getByTestId("web-search-searxng-url-input"), {
    target: { value: "http://127.0.0.1:8080" },
  });

  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-test-btn"));
  });

  await waitFor(() => {
    const statusText = view.getByTestId("web-search-status-banner").textContent ?? "";
    assert.ok(statusText.includes("SearXNG URL invalid"), statusText);
  });
  assert.equal(testCalls, 0, "webSearchTest MUST NOT run after a failed save");
});

test("AgentWebSearchSettingsTab renders structured ShellError objects without [object Object]", async () => {
  let rejectSaveWith: unknown = {
    code: "INVALID_ARGUMENT",
    message: "SearXNG address blocked by SSRF policy",
  };
  let rejectTestWith: unknown = {
    code: "TIMEOUT",
    message: "Bing upstream timed out",
  };

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    agent: {
      ...base.agent,
      webSearchSettingsGet: async () => ({
        enabled: true,
        provider: "searxng",
        searxng_url: "https://searx.example.org",
        allow_local_searxng: false,
        api_keys_ready: {
          tavily: false,
          exa: false,
          serper: false,
          brave: false,
        },
      }),
      webSearchSettingsSave: async () => {
        throw rejectSaveWith;
      },
      webSearchTest: async () => {
        throw rejectTestWith;
      },
    },
  });

  const view = render(
    <I18nProvider>
      <AgentWebSearchSettingsTab />
    </I18nProvider>
  );

  await waitFor(() => {
    assert.equal(view.getByTestId("web-search-searxng-url-input") !== null, true);
  });

  // 1. Structured { code, message } save rejection
  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-save-btn"));
  });
  await waitFor(() => {
    const statusText = view.getByTestId("web-search-status-banner").textContent ?? "";
    assert.ok(statusText.includes("SearXNG address blocked by SSRF policy"), statusText);
    assert.equal(statusText.includes("[object Object]"), false, statusText);
  });

  // 2. ShellError { code, message_key, context } save rejection (real Tauri IPC shape)
  rejectSaveWith = {
    code: "INVALID_ARGUMENT",
    message_key: "application_service.invalid_request",
    context: "SearXNG URL invalid: localhost blocked",
  };
  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-save-btn"));
  });
  await waitFor(() => {
    const statusText = view.getByTestId("web-search-status-banner").textContent ?? "";
    assert.ok(statusText.includes("SearXNG URL invalid: localhost blocked"), statusText);
    assert.equal(statusText.includes("[object Object]"), false, statusText);
  });

  // 3. Structured object test rejection when save succeeds
  registerTestDesktopShellBridge({
    ...base,
    agent: {
      ...base.agent,
      webSearchSettingsGet: async () => ({
        enabled: true,
        provider: "auto",
        searxng_url: "",
        allow_local_searxng: false,
        api_keys_ready: {
          tavily: false,
          exa: false,
          serper: false,
          brave: false,
        },
      }),
      webSearchSettingsSave: async (payload) => ({
        enabled: payload.enabled,
        provider: payload.provider,
        searxng_url: payload.searxng_url,
        allow_local_searxng: payload.allow_local_searxng,
        api_keys_ready: {
          tavily: false,
          exa: false,
          serper: false,
          brave: false,
        },
      }),
      webSearchTest: async () => {
        throw rejectTestWith;
      },
    },
  });

  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-test-btn"));
  });
  await waitFor(() => {
    const statusText = view.getByTestId("web-search-status-banner").textContent ?? "";
    assert.ok(statusText.includes("Bing upstream timed out"), statusText);
    assert.equal(statusText.includes("[object Object]"), false, statusText);
  });

  // Empty object fallback still avoids [object Object]
  rejectTestWith = {};
  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-test-btn"));
  });
  await waitFor(() => {
    const statusText = view.getByTestId("web-search-status-banner").textContent ?? "";
    assert.equal(statusText.includes("[object Object]"), false, statusText);
  });
});

test("AgentWebSearchSettingsTab isolates hidden invalid SearXNG draft when switching to tavily or auto", async () => {
  const savedValidSearxngUrl = ["https:", "", ["searx", "example", "org"].join(".")].join("/");
  let state: AgentWebSearchSettingsView = {
    enabled: true,
    provider: "searxng",
    searxng_url: savedValidSearxngUrl,
    allow_local_searxng: false,
    api_keys_ready: {
      tavily: false,
      exa: false,
      serper: false,
      brave: false,
    },
  };
  const savedPayloads: AgentWebSearchSettingsSave[] = [];

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    agent: {
      ...base.agent,
      webSearchSettingsGet: async () => ({
        ...state,
        api_keys_ready: { ...state.api_keys_ready },
      }),
      webSearchSettingsSave: async (payload) => {
        savedPayloads.push(payload);
        state = {
          enabled: payload.enabled,
          provider: payload.provider,
          searxng_url: payload.searxng_url,
          allow_local_searxng: payload.allow_local_searxng,
          api_keys_ready: {
            ...state.api_keys_ready,
            tavily: Boolean(payload.api_keys?.tavily) || state.api_keys_ready.tavily,
          },
        };
        return { ...state, api_keys_ready: { ...state.api_keys_ready } };
      },
    },
  });

  const view = render(
    <I18nProvider>
      <AgentWebSearchSettingsTab />
    </I18nProvider>
  );

  const searxInput = (await waitFor(() =>
    view.getByTestId("web-search-searxng-url-input")
  )) as HTMLInputElement;
  assert.equal(searxInput.value, savedValidSearxngUrl);

  // 1. Type an invalid SearXNG URL while SearXNG is selected -> blocks save on searxng
  fireEvent.change(searxInput, { target: { value: "not-a-valid-searxng-url" } });
  fireEvent.blur(searxInput);
  assert.ok(view.getByTestId("web-search-searxng-url-error") !== null);
  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-save-btn"));
  });
  assert.equal(savedPayloads.length, 0);

  // 2. Switch provider to tavily (SearXNG field hidden) -> save succeeds cleanly and preserves last valid searxng_url
  fireEvent.click(view.getByTestId("web-search-provider-tavily"));
  assert.equal(view.queryByTestId("web-search-searxng-url-input"), null);
  fireEvent.change(view.getByTestId("web-search-api-key-input"), {
    target: { value: "tvly-fixture-isolated" },
  });
  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-save-btn"));
  });
  assert.equal(savedPayloads.length, 1);
  assert.equal(savedPayloads[0]?.provider, "tavily");
  assert.equal(savedPayloads[0]?.searxng_url, savedValidSearxngUrl);
  assert.notEqual(savedPayloads[0]?.searxng_url, "not-a-valid-searxng-url");

  // 3. Re-enter an invalid SearXNG draft and switch to auto -> save succeeds cleanly and never sends invalid draft
  fireEvent.click(view.getByTestId("web-search-provider-searxng"));
  fireEvent.change(view.getByTestId("web-search-searxng-url-input"), {
    target: { value: "invalid://bad-draft" },
  });
  fireEvent.click(view.getByTestId("web-search-provider-auto"));
  assert.equal(view.queryByTestId("web-search-searxng-url-input"), null);
  await act(async () => {
    fireEvent.click(view.getByTestId("web-search-save-btn"));
  });
  assert.equal(savedPayloads.length, 2);
  assert.equal(savedPayloads[1]?.provider, "auto");
  assert.equal(savedPayloads[1]?.searxng_url, savedValidSearxngUrl);
});
