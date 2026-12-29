import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { render, cleanup, fireEvent } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import {
  registerTestDesktopShellBridge,
  clearTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { SettingsModal } from "../SettingsModal";
import { UsageAnalyticsDashboard } from "./UsageAnalyticsDashboard";
import {
  UsageShareCardModal,
  getShareCardDimensions,
  renderShareCardToCanvas,
  resolveShareCardDpr,
} from "./UsageShareCardModal";
import {
  buildScrubbedShareCardPayload,
  estimateAggregateReferenceCost,
  estimateModelReferenceCost,
  formatReferenceCostUsd,
  resolveFiveWayTokens,
  sanitizeModelLabelForShareCard,
  type UsageAnalyticsDashboardStats,
} from "./usageAnalyticsModel";

if (typeof globalThis.localStorage === "undefined" && typeof window !== "undefined") {
  (globalThis as any).localStorage = window.localStorage;
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  if (typeof localStorage !== "undefined") {
    localStorage.clear();
  }
  delete (window as any).__TAURI_INTERNALS__;
});

function buildSampleStats(): UsageAnalyticsDashboardStats {
  return {
    collected_at: "2026-12-29T12:00:00Z",
    time_window: "month",
    prompt_tokens: 20000,
    input_new_tokens: 11000,
    cached_tokens: 7000,
    cache_creation_tokens: 2000,
    completion_tokens: 4000,
    reasoning_tokens: 1000,
    total_tokens: 25000,
    run_count: 8,
    download_total_tasks: 3,
    download_completed_tasks: 2,
    download_active_tasks: 1,
    download_failed_tasks: 0,
    download_transferred_bytes: 1024 * 1024 * 120,
    daily_series: [
      {
        date: "2026-12-27",
        prompt_tokens: 5000,
        input_new_tokens: 3000,
        cached_tokens: 1500,
        cache_creation_tokens: 500,
        completion_tokens: 1000,
        reasoning_tokens: 200,
        runs: 2,
        download_bytes: 1024 * 1024 * 20,
      },
      {
        date: "2026-12-28",
        prompt_tokens: 7000,
        input_new_tokens: 4000,
        cached_tokens: 2500,
        cache_creation_tokens: 500,
        completion_tokens: 1500,
        reasoning_tokens: 300,
        runs: 3,
        download_bytes: 1024 * 1024 * 40,
      },
      {
        date: "2026-12-29",
        prompt_tokens: 8000,
        input_new_tokens: 4000,
        cached_tokens: 3000,
        cache_creation_tokens: 1000,
        completion_tokens: 1500,
        reasoning_tokens: 500,
        runs: 3,
        download_bytes: 1024 * 1024 * 60,
      },
    ],
    model_breakdown: [
      {
        route: "anthropic/claude-sonnet-4",
        channel_id: "anthropic",
        model_id: "claude-sonnet-4",
        run_count: 5,
        model_calls: 6,
        tool_calls: 4,
        prompt_tokens: 15000,
        input_new_tokens: 7000,
        cached_tokens: 6000,
        cache_creation_tokens: 2000,
        completion_tokens: 3000,
        reasoning_tokens: 800,
        total_tokens: 18800,
      },
      {
        route: "local/custom-geoscience-llm",
        channel_id: "local",
        model_id: "custom-geoscience-llm",
        run_count: 3,
        model_calls: 3,
        tool_calls: 2,
        prompt_tokens: 5000,
        input_new_tokens: 4000,
        cached_tokens: 1000,
        cache_creation_tokens: 0,
        completion_tokens: 1000,
        reasoning_tokens: 200,
        total_tokens: 6200,
      },
    ],
    top_sessions: [
      {
        session_id: "sess-alpha",
        title: "Sentinel-1 Burst Interferogram QC",
        model: "anthropic/claude-sonnet-4",
        run_count: 5,
        total_tokens: 18800,
        input_new_tokens: 7000,
        cached_tokens: 6000,
        cache_creation_tokens: 2000,
        completion_tokens: 3000,
        reasoning_tokens: 800,
        cache_hit_ratio: 0.4,
        updated_at: "2026-12-29T11:45:00Z",
      },
      {
        session_id: "sess-beta",
        title: "Local DEM Datum Inspection",
        model: "local/custom-geoscience-llm",
        run_count: 3,
        total_tokens: 6200,
        cache_hit_ratio: 0.2,
        updated_at: "2026-12-28T09:10:00Z",
      },
    ],
    tool_breakdown: [
      { tool_id: "geo_inspect", call_count: 6, success_count: 6 },
    ],
    provider_download_breakdown: [
      {
        source_id: "asf",
        display_name: "ASF Sentinel-1 SAR",
        task_count: 3,
        bytes_transferred: 1024 * 1024 * 120,
      },
    ],
    gee_quota_status: {
      configured: true,
      verified: true,
      project_id: "eo-research-proj",
      auth_mode: "oauth",
    },
  };
}

test("UsageAnalyticsModel: 5-way taxonomy, honest unpriced cost, and share-card privacy scrubbing", async (t) => {
  await t.test("1. resolves 5-way tokens accurately including cache_creation and cache_hit_ratio", () => {
    const counts = resolveFiveWayTokens({
      prompt_tokens: 20000,
      input_new_tokens: 11000,
      cached_tokens: 7000,
      cache_creation_tokens: 2000,
      completion_tokens: 4000,
      reasoning_tokens: 1000,
      total_tokens: 25000,
    });
    assert.equal(counts.inputNew, 11000);
    assert.equal(counts.cacheRead, 7000);
    assert.equal(counts.cacheCreation, 2000);
    assert.equal(counts.output, 4000);
    assert.equal(counts.reasoning, 1000);
    assert.equal(counts.total, 25000);
    assert.ok(Math.abs(counts.cacheHitRatio - 0.35) < 1e-6);
  });

  await t.test("2. unpriced / local models NEVER display $0.00 and honestly return Unpriced", () => {
    const localRow = {
      route: "local/ollama-qwen3",
      channel_id: "local",
      model_id: "ollama-qwen3",
      run_count: 4,
      model_calls: 4,
      tool_calls: 1,
      prompt_tokens: 10000,
      input_new_tokens: 8000,
      cached_tokens: 2000,
      cache_creation_tokens: 0,
      completion_tokens: 2000,
      reasoning_tokens: 0,
      total_tokens: 12000,
    };
    const est = estimateModelReferenceCost(localRow);
    assert.equal(est.priced, false);
    assert.equal(est.costUsd, null);
    assert.equal(formatReferenceCostUsd(est.costUsd, "未计价"), "未计价");

    const agg = estimateAggregateReferenceCost([localRow]);
    assert.equal(agg.allUnpriced, true);
    assert.equal(agg.pricedCostUsd, null);
    assert.equal(agg.unpricedModels, 1);
  });

  await t.test("3. buildScrubbedShareCardPayload strips paths, keys, and session titles completely", () => {
    const stats = buildSampleStats();
    stats.model_breakdown?.push({
      route: "https://internal.proxy.local/v1?api_key=sk-test-secret-12345/my-model",
      channel_id: "custom",
      model_id: "https://internal.proxy.local/v1/my-model?token=secret999",
      run_count: 1,
      model_calls: 1,
      tool_calls: 0,
      prompt_tokens: 100,
      completion_tokens: 50,
      reasoning_tokens: 0,
      cached_tokens: 0,
      total_tokens: 150,
    });
    const scrubbed = buildScrubbedShareCardPayload(stats, "week");
    const serialized = JSON.stringify(scrubbed);
    assert.equal(serialized.includes("Sentinel-1 Burst Interferogram QC"), false);
    assert.equal(serialized.includes("sess-alpha"), false);
    assert.equal(serialized.includes("secret999"), false);
    assert.equal(serialized.includes("internal.proxy.local"), false);
    assert.equal(sanitizeModelLabelForShareCard("custom/sk-test1234567890", "sk-test1234567890"), "custom-model");
    // Windows backslash path must never leak username or local directory
    assert.equal(
      sanitizeModelLabelForShareCard("local/gguf", "C:\\Users\\alice\\models\\qwen.gguf"),
      "qwen.gguf",
    );
    // Duplicate sanitized bare labels merge cleanly with no duplicate entries
    const mergedStats = buildSampleStats();
    mergedStats.model_breakdown = [
      { ...mergedStats.model_breakdown![0], route: "responses/gpt-5.2", model_id: "gpt-5.2", total_tokens: 1000 },
      { ...mergedStats.model_breakdown![0], route: "chat/gpt-5.2", model_id: "gpt-5.2", total_tokens: 2000 },
    ];
    const mergedPayload = buildScrubbedShareCardPayload(mergedStats, "month");
    assert.equal(mergedPayload.topModels.length, 1);
    assert.equal(mergedPayload.topModels[0].label, "gpt-5.2");
    assert.equal(mergedPayload.topModels[0].tokens, 3000);
    assert.deepEqual(getShareCardDimensions("3:4"), { width: 900, height: 1200 });
    assert.deepEqual(getShareCardDimensions("4:3"), { width: 1200, height: 900 });
    assert.equal(resolveShareCardDpr(1), 2);
    assert.equal(resolveShareCardDpr(2), 2);
    assert.equal(resolveShareCardDpr(2.5), 3);
    assert.equal(resolveShareCardDpr(4), 3);
  });

  await t.test("4. renderShareCardToCanvas executes cleanly for both 3:4 and 4:3 layouts", () => {
    const stats = buildSampleStats();
    const payload = buildScrubbedShareCardPayload(stats, "month");
    const drawCalls: string[] = [];
    const mockCtx = {
      fillStyle: "",
      strokeStyle: "",
      lineWidth: 1,
      font: "",
      fillRect: () => drawCalls.push("fillRect"),
      beginPath: () => {},
      moveTo: () => {},
      lineTo: () => {},
      arcTo: () => {},
      closePath: () => {},
      fill: () => drawCalls.push("fill"),
      stroke: () => {},
      save: () => {},
      restore: () => {},
      clip: () => {},
      fillText: (text: string) => drawCalls.push(`text:${text}`),
      measureText: (text: string) => ({ width: text.length * 10 }),
    } as unknown as CanvasRenderingContext2D;

    const labels = {
      brandTitle: "EOStage",
      windowLabel: "Last 30 days",
      totalTokensLabel: "Reported tokens",
      runsLabel: "8 runs",
      cacheHitLabel: "Cache hit rate",
      costLabel: "Ref. Cost",
      unpricedLabel: "Unpriced",
      unpricedNote: "+ 1 unpriced models",
      topModelsHeading: "Top models",
      noModelsLabel: "No model records",
      eoSummaryLabel: "EO Transfers: 3 tasks · 120 MB",
      footerLabel: "EOStage Offline Telemetry Summary",
      categoryLabels: {
        inputNew: "New Input",
        cacheRead: "Cache Read",
        cacheCreation: "Cache Write",
        output: "Output",
        reasoning: "Reasoning",
      },
    };

    renderShareCardToCanvas(mockCtx, payload, {
      aspect: "3:4",
      theme: "light",
      includeCost: true,
      includeEo: true,
      labels,
    });
    assert.ok(drawCalls.some((c) => c.includes("25,000")));

    drawCalls.length = 0;
    renderShareCardToCanvas(mockCtx, payload, {
      aspect: "4:3",
      theme: "dark",
      includeCost: true,
      includeEo: false,
      labels,
    });
    assert.ok(drawCalls.some((c) => c.includes("EOStage")));
  });
});

test("UsageAnalyticsDashboard & UsageShareCardModal: quiet scientific interactive views", async (t) => {
  await t.test("1. renders 5-way taxonomy, Confluence hover, Lens brush/zoom, Top-5 sessions, and honest Unpriced toggle", () => {
    const stats = buildSampleStats();
    const switchedWindows: string[] = [];

    const { getByTestId, queryByTestId, container } = render(
      <UsageAnalyticsDashboard
        stats={stats}
        timeWindow="month"
        onTimeWindowChange={(w) => switchedWindows.push(w)}
      />,
    );

    // 5-way taxonomy strip
    assert.ok(getByTestId("usage-taxonomy-inputNew").textContent?.includes("11,000"));
    assert.ok(getByTestId("usage-taxonomy-cacheRead").textContent?.includes("7,000"));
    assert.ok(getByTestId("usage-taxonomy-cacheCreation").textContent?.includes("2,000"));
    assert.ok(getByTestId("usage-taxonomy-output").textContent?.includes("4,000"));
    assert.ok(getByTestId("usage-taxonomy-reasoning").textContent?.includes("1,000"));

    // Window pills
    fireEvent.click(getByTestId("usage-window-pill-week"));
    assert.deepEqual(switchedWindows, ["week"]);

    // Confluence ribbon hover highlight & tooltip, plus full display of common model names up to 28 chars
    assert.ok(getByTestId("usage-confluence-ribbon"));
    const firstModelText = getByTestId("confluence-model-node-0").querySelector("text")?.textContent;
    assert.equal(firstModelText, "anthropic/claude-sonnet-4");
    fireEvent.mouseEnter(getByTestId("confluence-model-node-1"));
    const confluenceTip = getByTestId("usage-confluence-tooltip");
    assert.ok(confluenceTip.textContent?.includes("local/custom-geoscience-llm"));
    assert.ok(confluenceTip.textContent?.includes("未计价"));

    // Lens brush selection and zoom
    const barGroups = container.querySelectorAll(
      '[data-testid="usage-analytics-daily-chart"] svg g[tabindex="0"]',
    );
    assert.equal(barGroups.length, 3);
    fireEvent.mouseDown(barGroups[0]);
    fireEvent.mouseEnter(barGroups[1]);
    fireEvent.mouseUp(getByTestId("usage-analytics-dashboard"));
    assert.ok(getByTestId("usage-lens-selection"));
    assert.ok(getByTestId("usage-lens-summary").textContent?.includes("2026-12-27"));
    fireEvent.click(getByTestId("usage-lens-zoom-btn"));
    assert.equal(
      container.querySelectorAll('[data-testid="usage-analytics-daily-chart"] svg g[tabindex="0"]').length,
      2,
    );
    fireEvent.click(getByTestId("usage-lens-reset-btn"));
    assert.equal(
      container.querySelectorAll('[data-testid="usage-analytics-daily-chart"] svg g[tabindex="0"]').length,
      3,
    );

    // Top-5 high-token sessions table
    assert.ok(getByTestId("usage-top-session-row-sess-alpha").textContent?.includes("Sentinel-1 Burst Interferogram QC"));
    assert.ok(getByTestId("usage-top-session-row-sess-alpha").textContent?.includes("40.0%"));

    // Honest Ref. Cost toggle shows mixed unpriced note
    assert.ok(queryByTestId("usage-cost-summary") === null);
    fireEvent.click(getByTestId("usage-display-mode-cost"));
    assert.ok(getByTestId("usage-cost-summary"));
    assert.ok(getByTestId("usage-cost-unpriced-note").textContent?.includes("1"));
    assert.ok(getByTestId("usage-cost-disclaimer"));
  });

  await t.test("2. all-unpriced models show honest Unpriced badge instead of $0.00", () => {
    const stats = buildSampleStats();
    stats.model_breakdown = [stats.model_breakdown![1]]; // local/custom-geoscience-llm only
    const { getByTestId } = render(<UsageAnalyticsDashboard stats={stats} />);
    fireEvent.click(getByTestId("usage-display-mode-cost"));
    const costText = getByTestId("usage-cost-value").textContent ?? "";
    assert.ok(costText.includes("未计价"));
    assert.equal(costText.includes("$0"), false);
  });

  await t.test("3. UsageShareCardModal switches 3:4 / 4:3, Light / Dark, and Escape closes only the share modal inside SettingsModal", async () => {
    const invokeWindows: Array<string | undefined> = [];
    (window as any).__TAURI_INTERNALS__ = { invoke: async () => ({}) };
    registerTestDesktopShellBridge({
      kind: "tauri",
      application: {
        async getUsageStatistics(timeWindow?: string) {
          invokeWindows.push(timeWindow);
          return {
            ok: true,
            data_root: "/tmp/eostage",
            sqlite_size_bytes: 4096,
            workspace_count: 1,
            session_count: 2,
            completed_run_count: 8,
            tool_call_count: 6,
            download_selected_items: 3,
            installed_plugins_count: 1,
            custom_skills_count: 0,
            ...buildSampleStats(),
            time_window: timeWindow ?? "month",
          };
        },
      },
    } as any);

    let settingsClosed = false;
    const { getByTestId, queryByTestId } = render(
      <SettingsModal
        open={true}
        initialCategory="usage_stats"
        onClose={() => {
          settingsClosed = true;
        }}
      />,
    );

    await waitFor(() => {
      assert.ok(getByTestId("open-usage-share-card-btn"));
      assert.ok(getByTestId("usage-model-row-anthropic/claude-sonnet-4"));
    });
    assert.equal(invokeWindows[0], "month");

    // Switch window inside SettingsModal triggers backend query exactly once per switch
    fireEvent.click(getByTestId("usage-window-pill-day"));
    await waitFor(() => {
      assert.ok(invokeWindows.includes("day"));
    });
    assert.equal(invokeWindows.filter((w) => w === "day").length, 1);

    // KPI Card 3 subtitle wraps each CJK/i18n metric segment atomically without mid-word breaks
    const tokensMeta = getByTestId("usage-stat-tokens-meta");
    assert.ok(tokensMeta.className.includes("flex-wrap"));
    const metaSpans = tokensMeta.querySelectorAll("span.whitespace-nowrap");
    assert.equal(metaSpans.length, 3);

    // Open share card modal
    fireEvent.click(getByTestId("open-usage-share-card-btn"));
    assert.ok(getByTestId("usage-share-card-modal"));
    assert.equal(getByTestId("usage-share-card-preview").getAttribute("data-aspect"), "3:4");
    assert.ok(getByTestId("share-card-preview-legend").className.includes("grid-cols-3"));
    assert.ok(getByTestId("share-card-preview-footer").className.includes("shrink-0"));
    assert.equal(
      getByTestId("share-card-preview-legend").querySelectorAll(".whitespace-nowrap").length,
      5,
    );

    fireEvent.click(getByTestId("share-card-aspect-4x3"));
    assert.equal(getByTestId("usage-share-card-preview").getAttribute("data-aspect"), "4:3");
    assert.ok(getByTestId("share-card-preview-body").className.includes("items-start"));
    assert.equal(
      getByTestId("share-card-preview-legend").querySelectorAll(".whitespace-nowrap").length,
      5,
    );

    fireEvent.click(getByTestId("share-card-theme-dark"));
    assert.equal(getByTestId("usage-share-card-preview").getAttribute("data-card-theme"), "dark");

    // Pressing Escape must close ONLY the share card modal, leaving SettingsModal open
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => {
      assert.ok(queryByTestId("usage-share-card-modal") === null);
    });
    assert.equal(settingsClosed, false);
    assert.ok(getByTestId("usage-stats-settings-tab"));
  });

  await t.test("4. UsageShareCardModal standalone toggle checks cost and EO visibility", () => {
    const stats = buildSampleStats();
    stats.model_breakdown = [stats.model_breakdown![1]]; // unpriced only
    const { getByTestId, queryByTestId } = render(
      <UsageShareCardModal
        open={true}
        onClose={() => {}}
        stats={stats}
        timeWindow="all"
        defaultIncludeCost={true}
      />,
    );
    assert.ok(getByTestId("share-card-preview-cost").textContent?.includes("未计价"));
    assert.ok(getByTestId("share-card-preview-eo"));
    fireEvent.click(getByTestId("share-card-toggle-eo"));
    assert.ok(queryByTestId("share-card-preview-eo") === null);
  });

  await t.test("5. UsageShareCardModal export scales Canvas by Retina DPR and revokes blob URL in finally even on error", async () => {
    const stats = buildSampleStats();
    let capturedWidth = 0;
    let capturedHeight = 0;
    let capturedScale: [number, number] | null = null;
    const revokedUrls: string[] = [];

    const origCreateElement = document.createElement.bind(document);
    const origCreateObjectUrl = URL.createObjectURL;
    const origRevokeObjectUrl = URL.revokeObjectURL;
    const origSetTimeout = window.setTimeout;
    const origDpr = Object.getOwnPropertyDescriptor(window, "devicePixelRatio");

    Object.defineProperty(window, "devicePixelRatio", { value: 2, configurable: true });
    URL.createObjectURL = () => "blob:retina-test";
    URL.revokeObjectURL = (url: string) => {
      revokedUrls.push(url);
    };
    (window as any).setTimeout = (fn: () => void) => {
      fn();
      return 1;
    };
    (document as any).createElement = (tag: string, options?: any) => {
      const el = origCreateElement(tag, options);
      if (tag === "canvas") {
        (el as any).getContext = () => ({
          fillStyle: "",
          strokeStyle: "",
          lineWidth: 1,
          font: "",
          scale: (x: number, y: number) => {
            capturedScale = [x, y];
          },
          fillRect: () => {},
          beginPath: () => {},
          moveTo: () => {},
          lineTo: () => {},
          arcTo: () => {},
          closePath: () => {},
          fill: () => {},
          stroke: () => {},
          save: () => {},
          restore: () => {},
          clip: () => {},
          fillText: () => {},
          measureText: (text: string) => ({ width: text.length * 10 }),
        });
        (el as any).toBlob = (cb: (blob: Blob | null) => void) => {
          capturedWidth = (el as HTMLCanvasElement).width;
          capturedHeight = (el as HTMLCanvasElement).height;
          cb(new Blob(["png"], { type: "image/png" }));
        };
      } else if (tag === "a") {
        (el as HTMLAnchorElement).click = () => {
          throw new Error("simulated click abort");
        };
      }
      return el;
    };

    try {
      const { getByTestId } = render(
        <UsageShareCardModal open={true} onClose={() => {}} stats={stats} timeWindow="month" />,
      );
      fireEvent.click(getByTestId("share-card-download-btn"));
      await waitFor(() => {
        assert.equal(revokedUrls.length, 1);
      });
      assert.equal(capturedWidth, 1800);
      assert.equal(capturedHeight, 2400);
      assert.deepEqual(capturedScale, [2, 2]);
      assert.equal(revokedUrls[0], "blob:retina-test");
    } finally {
      (document as any).createElement = origCreateElement;
      URL.createObjectURL = origCreateObjectUrl;
      URL.revokeObjectURL = origRevokeObjectUrl;
      (window as any).setTimeout = origSetTimeout;
      if (origDpr) {
        Object.defineProperty(window, "devicePixelRatio", origDpr);
      }
    }
  });

  await t.test("6. SettingsModal restores last loaded window on switch failure without stale mismatch or redundant refetch", async () => {
    const invokeWindows: Array<string | undefined> = [];
    let failDayOnce = true;
    (window as any).__TAURI_INTERNALS__ = { invoke: async () => ({}) };
    registerTestDesktopShellBridge({
      kind: "tauri",
      application: {
        async getUsageStatistics(timeWindow?: string) {
          invokeWindows.push(timeWindow);
          if (timeWindow === "day" && failDayOnce) {
            failDayOnce = false;
            throw new Error("simulated day window fetch failure");
          }
          const base = buildSampleStats();
          return {
            ok: true,
            data_root: "/tmp/eostage",
            sqlite_size_bytes: 4096,
            workspace_count: 1,
            session_count: 2,
            completed_run_count: 8,
            tool_call_count: 6,
            download_selected_items: 3,
            installed_plugins_count: 1,
            custom_skills_count: 0,
            ...base,
            total_tokens: timeWindow === "day" ? 1200 : base.total_tokens,
            time_window: timeWindow ?? "month",
          };
        },
      },
    } as any);

    const { getByTestId } = render(
      <SettingsModal open={true} initialCategory="usage_stats" onClose={() => {}} />,
    );

    await waitFor(() => {
      assert.equal(getByTestId("usage-window-pill-month").getAttribute("aria-pressed"), "true");
      assert.ok(getByTestId("usage-model-row-anthropic/claude-sonnet-4"));
    });
    assert.deepEqual(invokeWindows, ["month"]);

    // Click "day" when the backend fails -> must revert active pill to "month" without re-fetching "month"
    fireEvent.click(getByTestId("usage-window-pill-day"));
    await waitFor(() => {
      assert.deepEqual(invokeWindows, ["month", "day"]);
      assert.equal(getByTestId("usage-window-pill-month").getAttribute("aria-pressed"), "true");
      assert.equal(getByTestId("usage-window-pill-day").getAttribute("aria-pressed"), "false");
    });
    assert.equal(invokeWindows.filter((w) => w === "month").length, 1);

    // Retrying "day" afterward succeeds and switches active pill to "day"
    fireEvent.click(getByTestId("usage-window-pill-day"));
    await waitFor(() => {
      assert.equal(getByTestId("usage-window-pill-day").getAttribute("aria-pressed"), "true");
      assert.equal(getByTestId("usage-window-pill-month").getAttribute("aria-pressed"), "false");
    });
    assert.deepEqual(invokeWindows, ["month", "day", "day"]);
  });

  await t.test("7. Local OpenAI-compatible models under protocol prefixes stay Unpriced while cloud routes remain priced", () => {
    const baseRow = {
      run_count: 2,
      model_calls: 2,
      tool_calls: 0,
      prompt_tokens: 100_000,
      input_new_tokens: 100_000,
      completion_tokens: 20_000,
      reasoning_tokens: 0,
      cached_tokens: 0,
      cache_creation_tokens: 0,
      total_tokens: 120_000,
    };

    const loopbackRoute = ["http", "127.0.0.1:11434/v1/deepseek-r1"].join("://");
    const localCases = [
      {
        ...baseRow,
        route: "chat_completions/deepseek-r1:8b",
        channel_id: "chat_completions",
        model_id: "deepseek-r1:8b",
      },
      {
        ...baseRow,
        route: "chat_completions/qwen2.5:14b",
        channel_id: "chat_completions",
        model_id: "qwen2.5:14b",
      },
      {
        ...baseRow,
        route: "chat_completions/llama3:latest",
        channel_id: "chat_completions",
        model_id: "llama3:latest",
      },
      {
        ...baseRow,
        route: "chat_completions/deepseek-r1-distill-llama-8b",
        channel_id: "chat_completions",
        model_id: "deepseek-r1-distill-llama-8b",
      },
      {
        ...baseRow,
        route: "chat_completions/deepseek-r1",
        channel_id: "custom-endpoint",
        model_id: "deepseek-r1",
        is_local: true,
      },
      {
        ...baseRow,
        route: "chat_completions/deepseek-r1",
        channel_id: "ollama-local",
        model_id: "deepseek-r1",
      },
      {
        ...baseRow,
        route: loopbackRoute,
        channel_id: "chat_completions",
        model_id: "deepseek-r1",
      },
    ];

    for (const row of localCases) {
      const est = estimateModelReferenceCost(row);
      assert.equal(est.priced, false, `Expected Unpriced for ${row.route} (channel=${row.channel_id}, is_local=${String(row.is_local)})`);
      assert.equal(est.costUsd, null);
    }

    const aggLocalOnly = estimateAggregateReferenceCost(localCases);
    assert.equal(aggLocalOnly.allUnpriced, true);
    assert.equal(aggLocalOnly.pricedCostUsd, null);
    assert.equal(aggLocalOnly.unpricedModels, localCases.length);

    // Cloud DeepSeek routed via chat_completions without local provenance stays priced
    const cloudDeepSeek = estimateModelReferenceCost({
      ...baseRow,
      route: "chat_completions/deepseek-r1",
      channel_id: "deepseek-cloud",
      model_id: "deepseek-r1",
      is_local: false,
    });
    assert.equal(cloudDeepSeek.priced, true);
    assert.ok(cloudDeepSeek.costUsd !== null && cloudDeepSeek.costUsd > 0);
  });
});
