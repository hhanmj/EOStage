import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs, { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import React, { act } from "react";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import {
  RELEASE_CHANGELOG_CATEGORY_ORDER,
  RELEASE_CHANGELOG_ENTRIES,
  resolveReleaseEntrySections,
} from "@/shell/api/releaseChangelog";
import { NotificationPopover } from "./NotificationPopover";
import {
  extractClipboardFiles,
  mergeUniqueComposerAttachments,
  toWireAttachments,
  type ComposerAttachment,
} from "./agent/composerAttachments";
import { AgentComposer } from "./AgentComposer";
import { AgentContextHud } from "./AgentContextHud";
import { ImageLightboxModal } from "@/components/ui/ImageLightboxModal";
import { AgentModelPicker } from "./AgentModelPicker";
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
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (
      url.endsWith("/DesktopAgentWorkbench.tsx") ||
      url.endsWith("/WorkbenchMap.tsx") ||
      url.endsWith("/ModelChannelsSettingsTab.tsx")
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
const { DesktopActivityRail } = await import("./DesktopActivityRail");
const {
  SUBSCRIPTION_QUOTA_TTL_MS,
  invalidateSubscriptionQuotaCache,
} = await import("@/shell/components/settings/ModelChannelsSettingsTab");
hooks.deregister();

test("Beta 0.1.0-beta.1 regression fixes (#1, #3, #4, #5, #6, #7, #10, #11)", async (suite) => {
  suite.afterEach(() => {
    cleanup();
    clearTestDesktopShellBridge();
  });

  await suite.test("#1 releaseChangelog 仅包含真实的 0.1.5、0.1.4、0.1.3、0.1.2、0.1.1 与 0.1.0-beta.1 版本说明，且按 问题修复 -> 新功能 -> 体验优化 渲染中英文分类", () => {
    assert.equal(RELEASE_CHANGELOG_ENTRIES.length, 6);
    assert.equal(RELEASE_CHANGELOG_ENTRIES[0].version, "0.1.5");
    assert.equal(RELEASE_CHANGELOG_ENTRIES[1].version, "0.1.4");
    assert.equal(RELEASE_CHANGELOG_ENTRIES[2].version, "0.1.3");
    assert.equal(RELEASE_CHANGELOG_ENTRIES[3].version, "0.1.2");
    assert.equal(RELEASE_CHANGELOG_ENTRIES[4].version, "0.1.1");
    assert.equal(RELEASE_CHANGELOG_ENTRIES[5].version, "0.1.0-beta.1");
    assert.deepEqual(RELEASE_CHANGELOG_CATEGORY_ORDER, ["fixes", "features", "improvements"]);
    assert.equal(
      RELEASE_CHANGELOG_ENTRIES.some(
        (e) => e.version.startsWith("2026.11.") || e.version === "2.1.0" || e.version === "2.0.0" || e.version === "0.1.1-beta.1"
      ),
      false
    );

    const latestSectionsZh = resolveReleaseEntrySections(RELEASE_CHANGELOG_ENTRIES[0], "zh-CN");
    const latestSectionsEn = resolveReleaseEntrySections(RELEASE_CHANGELOG_ENTRIES[0], "en");
    assert.deepEqual(
      latestSectionsZh.map((s) => s.category),
      ["fixes", "features", "improvements"],
    );
    assert.deepEqual(
      latestSectionsEn.map((s) => s.category),
      ["fixes", "features", "improvements"],
    );

    try {
      // 1. zh-CN rendering inside NotificationPopover
      window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
      const zhView = render(
        <I18nProvider>
          <NotificationPopover open onClose={() => {}} initialTab="changelog" />
        </I18nProvider>,
      );
      const zhList = zhView.getByTestId("notification-changelog-list");
      const zhSections = Array.from(
        zhView.getByTestId("changelog-sections-0.1.5").children,
      ) as HTMLElement[];
      assert.deepEqual(
        zhSections.map((el) => el.getAttribute("data-testid")),
        [
          "changelog-section-0.1.5-fixes",
          "changelog-section-0.1.5-features",
          "changelog-section-0.1.5-improvements",
        ],
      );
      const zhText = zhList.textContent || "";
      const fixIdxZh = zhText.indexOf("问题修复");
      const featIdxZh = zhText.indexOf("新功能");
      const impIdxZh = zhText.indexOf("体验优化");
      assert.ok(fixIdxZh >= 0 && featIdxZh > fixIdxZh && impIdxZh > featIdxZh, zhText);
      zhSections.forEach((s, idx) => {
        const items = Array.from(s.querySelectorAll("li")).map((li) => li.textContent?.trim() ?? "");
        assert.ok(items.length >= 1, `zh-CN section ${idx} must have >=1 bullet`);
        for (const item of items) {
          assert.ok(item.length > 0, `zh-CN section ${idx} must have non-empty bullet text`);
        }
        assert.deepEqual(items, [...latestSectionsZh[idx].items]);
      });
      // Unreleased/removed entries must remain absent
      assert.equal(zhText.includes("0.1.1-beta.1"), false);
      assert.equal(zhText.includes("免费模型"), false);
      assert.equal(zhText.includes("HyP3"), false);
      // Previous 0.1.4, 0.1.3, 0.1.2 and 0.1.1 entries and legacy 0.1.0-beta.1 flat highlights still render cleanly
      assert.ok(zhView.getByTestId("changelog-sections-0.1.4"));
      assert.ok(zhView.getByTestId("changelog-sections-0.1.3"));
      assert.ok(zhView.getByTestId("changelog-sections-0.1.2"));
      assert.ok(zhView.getByTestId("changelog-sections-0.1.1"));
      const legacyCardZh = zhView.getByTestId("changelog-entry-0.1.0-beta.1");
      assert.ok(legacyCardZh.textContent?.includes("EOStage Beta 功能概览"));
      const legacyItemsZh = Array.from(legacyCardZh.querySelectorAll("li")).map(
        (li) => li.textContent?.trim() ?? "",
      );
      assert.equal(legacyItemsZh.length, 4);
      assert.ok(legacyItemsZh.every((item) => item.length > 0));
      zhView.unmount();

      // 2. en rendering inside NotificationPopover
      window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
      const enView = render(
        <I18nProvider>
          <NotificationPopover open onClose={() => {}} initialTab="changelog" />
        </I18nProvider>,
      );
      const enList = enView.getByTestId("notification-changelog-list");
      const enSections = Array.from(
        enView.getByTestId("changelog-sections-0.1.5").children,
      ) as HTMLElement[];
      assert.deepEqual(
        enSections.map((el) => el.getAttribute("data-testid")),
        [
          "changelog-section-0.1.5-fixes",
          "changelog-section-0.1.5-features",
          "changelog-section-0.1.5-improvements",
        ],
      );
      const enText = enList.textContent || "";
      const fixIdxEn = enText.indexOf("Bug Fixes");
      const featIdxEn = enText.indexOf("New Features");
      const impIdxEn = enText.indexOf("Improvements");
      assert.ok(fixIdxEn >= 0 && featIdxEn > fixIdxEn && impIdxEn > featIdxEn, enText);
      enSections.forEach((s, idx) => {
        const items = Array.from(s.querySelectorAll("li")).map((li) => li.textContent?.trim() ?? "");
        assert.ok(items.length >= 1, `en section ${idx} must have >=1 bullet`);
        for (const item of items) {
          assert.ok(item.length > 0, `en section ${idx} must have non-empty bullet text`);
        }
        assert.deepEqual(items, [...latestSectionsEn[idx].items]);
      });
      assert.equal(enText.includes("0.1.1-beta.1"), false);
      assert.equal(enText.includes("free model"), false);
      assert.equal(enText.includes("HyP3"), false);
      assert.ok(enView.getByTestId("changelog-sections-0.1.4"));
      assert.ok(enView.getByTestId("changelog-sections-0.1.3"));
      assert.ok(enView.getByTestId("changelog-sections-0.1.2"));
      assert.ok(enView.getByTestId("changelog-sections-0.1.1"));
      const legacyCardEn = enView.getByTestId("changelog-entry-0.1.0-beta.1");
      assert.ok(legacyCardEn.textContent?.includes("v0.1.0-beta.1"));
      assert.equal(legacyCardEn.querySelectorAll("li").length, 4);
      enView.unmount();
    } finally {
      window.localStorage.removeItem(LOCALE_STORAGE_KEY);
      setCurrentLocale("zh-CN");
    }
  });

  await suite.test("#3 暗黑模式勾选框与主填充前景统一使用 text-sp-accent-ink", () => {
    const checkedFiles = [
      "src/components/desktop/CatalogResultRow.tsx",
      "src/components/desktop/ManualWorkbench.tsx",
      "src/components/desktop/ManualConditionsPanel.tsx",
      "src/components/desktop/DesktopDownloadDrawer.tsx",
      "src/components/desktop/AgentConfirmCard.tsx",
      "src/components/desktop/GeeCatalogAutocomplete.tsx",
      "src/components/desktop/GeeScriptConfirmCard.tsx",
      "src/components/desktop/NisarMultiLevelSubsetModal.tsx",
      "src/components/desktop/OpticalAoiClipModal.tsx",
    ];
    for (const rel of checkedFiles) {
      const content = fs.readFileSync(path.resolve(process.cwd(), rel), "utf8");
      assert.equal(
        /bg-sp-accent-fill[^\n"]*text-white/.test(content),
        false,
        `${rel} should use text-sp-accent-ink instead of text-white on bg-sp-accent-fill`
      );
    }
  });

  await suite.test("#4 index.css 缩放小号文字与图标，DesktopActivityRail 保留折叠检索/消息入口并随 fontSize 同步放缩宽度", () => {
    const css = fs.readFileSync(path.resolve(process.cwd(), "src/index.css"), "utf8");
    for (const cls of [
      ".text-\\[9px\\]",
      ".text-\\[10px\\]",
      ".text-\\[10\\.5px\\]",
      ".text-\\[11px\\]",
      ".text-\\[11\\.5px\\]",
      ".sp-rail-icon",
      ".sp-rail-row",
      ".sp-rail-icon-btn",
    ]) {
      assert.ok(css.includes(cls), `index.css must include scaling rule for ${cls}`);
    }

    const baseView = render(
      <I18nProvider>
        <DesktopActivityRail
          activeRoute="agent"
          onNavigate={() => {}}
          expanded={false}
          fontSize={14}
        />
      </I18nProvider>
    );
    const navBase = baseView.container.querySelector("nav") as HTMLElement | null;
    assert.ok(navBase !== null);
    assert.equal(navBase.style.width, "52px");
    assert.ok(baseView.queryByTestId("rail-open-command-palette-btn") !== null);
    assert.ok(baseView.queryByTestId("rail-open-inbox-btn") !== null);
    cleanup();

    const largeView = render(
      <I18nProvider>
        <DesktopActivityRail
          activeRoute="agent"
          onNavigate={() => {}}
          expanded={false}
          fontSize={18}
        />
      </I18nProvider>
    );
    const navLarge = largeView.container.querySelector("nav") as HTMLElement | null;
    assert.ok(navLarge !== null);
    assert.equal(Number.parseInt(navLarge.style.width, 10) > 52, true);
    assert.ok(largeView.queryByTestId("rail-open-command-palette-btn") !== null);
    assert.ok(largeView.queryByTestId("rail-open-inbox-btn") !== null);
  });

  await suite.test("#5 订阅额度缓存 TTL 为 5 分钟且导出主动失效接口", () => {
    assert.equal(SUBSCRIPTION_QUOTA_TTL_MS, 5 * 60 * 1000);
    assert.equal(typeof invalidateSubscriptionQuotaCache, "function");
    invalidateSubscriptionQuotaCache("openai-codex");
  });

  await suite.test("#6 Agent 底部结果坞在空状态下支持下拉或双击收起关闭（无关闭按钮）", async () => {
    const base = createWorkbenchTestDesktopShellBridge();
    const agent = {
      sessionsList: async () => [
        {
          session_id: "sess-empty-dock",
          title: "空坞测试",
          created_at: new Date().toISOString(),
          updated_at: new Date().toISOString(),
          run_ids: [],
        },
      ],
      runsList: async () => [],
      streamPoll: async () => ({
        cursor: 1,
        events: [
          {
            seq: 1,
            kind: "message",
            payload: { role: "user", text: "你好", run_id: "r1" },
          },
        ],
      }),
      channelsGet: async () => [],
      sessionWork: async () => [],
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
    registerTestDesktopShellBridge({ ...base, agent });

    const view = render(
      <I18nProvider>
        <DesktopAgentWorkbench openSessionId="sess-empty-dock" panelOpen={true} />
      </I18nProvider>
    );

    await waitFor(() => {
      assert.ok(view.queryByTestId("agent-panel-tab-results") !== null);
    });
    fireEvent.click(view.getByTestId("agent-panel-tab-results"));
    fireEvent.click(view.getByTestId("agent-panel-tab-map"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("agent-map-split-results-pane") !== null);
    });
    const pane = view.getByTestId("agent-map-split-results-pane");
    assert.ok(pane.className.includes("min-h-0"));

    const handle = view.getByTestId("agent-dock-resize-handle");
    fireEvent.doubleClick(handle);
    await waitFor(() => {
      assert.ok(view.queryByTestId("agent-map-split-results-pane") === null);
    });
  });

  await suite.test("#7 切页重挂载后运行中思考计时器从后端 started_at 延续不归零", async () => {
    const tenSecAgoIso = new Date(Date.now() - 10_000).toISOString();
    const base = createWorkbenchTestDesktopShellBridge();
    const agent = {
      sessionsList: async () => [
        {
          session_id: "sess-timer",
          title: "计时测试",
          created_at: tenSecAgoIso,
          updated_at: tenSecAgoIso,
          run_ids: ["run-live-1"],
        },
      ],
      sessionsCreate: async () => ({
        session_id: "sess-timer",
        title: "计时测试",
        created_at: tenSecAgoIso,
        updated_at: tenSecAgoIso,
        run_ids: ["run-live-1"],
      }),
      runsList: async () => [
        {
          run_id: "run-live-1",
          session_id: "sess-timer",
          started_at: tenSecAgoIso,
          ended_at: null,
          status: "running",
        },
      ],
      streamPoll: async () => ({ cursor: 0, events: [] }),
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
      sessionWork: async () => [],
      permissionModeGet: async () => ({
        effective: "auto_approve",
        session_override: null,
        global_default: "auto_approve",
      }),
      activityStatus: async () => ({
        busy: true,
        active_runs: 1,
        queued_tasks: 0,
        running_tasks: 0,
        pausing_tasks: 0,
      }),
    } as unknown as DesktopAgentBridge;
    registerTestDesktopShellBridge({ ...base, agent });

    const first = render(
      <I18nProvider>
        <DesktopAgentWorkbench openSessionId="sess-timer" />
      </I18nProvider>
    );
    await waitFor(() => {
      assert.ok(first.queryByTestId("agent-thinking-toggle") !== null);
    });
    const firstLabel = first.getByTestId("agent-thinking-toggle").textContent || "";
    const match1 = /思考中 · (\d+\.\d) 秒/.exec(firstLabel);
    assert.ok(match1 !== null && Number.parseFloat(match1[1]) >= 8.0, `Expected >=8.0s, got ${firstLabel}`);

    first.unmount();

    const second = render(
      <I18nProvider>
        <DesktopAgentWorkbench openSessionId="sess-timer" />
      </I18nProvider>
    );
    await waitFor(() => {
      assert.ok(second.queryByTestId("agent-thinking-toggle") !== null);
    });
    const secondLabel = second.getByTestId("agent-thinking-toggle").textContent || "";
    const match2 = /思考中 · (\d+\.\d) 秒/.exec(secondLabel);
    assert.ok(match2 !== null && Number.parseFloat(match2[1]) >= 8.0, `Expected >=8.0s after remount, got ${secondLabel}`);
  });

  await suite.test("#10 AgentModelPicker 默认单卡片按内容贴合 max-h-[216px] 滚动，点击渠道头展开独立渠道切换卡片", () => {
    const view = render(
      <I18nProvider>
        <AgentModelPicker
          sessionId={null}
          ready={true}
          channels={[
            {
              id: "official",
              protocol: "openai_chat",
              base_url: "https://example.invalid",
              model: "glm-5.3-flash",
              models: [{ id: "glm-5.3-flash", label: "glm-5.3-flash", reasoning_modes: [] }],
              key_ready: true,
              is_default: true,
            },
            {
              id: "openai-codex",
              protocol: "responses",
              base_url: "https://chatgpt.com/backend-api/codex",
              model: "gpt-5.4",
              models: [{ id: "gpt-5.4", label: "gpt-5.4", reasoning_modes: [] }],
              key_ready: true,
              is_default: false,
            },
          ]}
          onChange={() => {}}
        />
      </I18nProvider>
    );

    fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
    assert.ok(view.getByTestId("agent-model-picker-popover"));
    assert.ok(view.getByTestId("model-picker-card"));
    assert.ok(view.getByTestId("model-picker-models-pane"));
    assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
    assert.ok(view.getByTestId("model-picker-active-channel-header"));
    const list = view.getByTestId("model-picker-models-list");
    assert.ok(list.className.includes("max-h-[216px]"));
    assert.ok(list.className.includes("overflow-y-auto"));
    assert.ok(list.className.includes("eo-visible-scrollbar"));
    assert.equal(list.className.includes("h-[240px]"), false);
    assert.equal(list.className.includes("h-[276px]"), false);

    fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
    assert.ok(view.getByTestId("model-picker-channels-pane"));
    const channelsList = view.getByTestId("model-picker-channels-list");
    assert.ok(channelsList.className.includes("max-h-[216px]"));
    assert.ok(channelsList.className.includes("overflow-y-auto"));
    assert.ok(channelsList.className.includes("eo-visible-scrollbar"));
    assert.ok(view.getByTestId("model-picker-channel-official"));
    assert.ok(view.getByTestId("model-picker-channel-openai-codex"));
  });

  await suite.test("#11 剪贴板防重（items/files 与内容去重）及图片大图预览灯箱（缩放/重置/切图/关闭）", async () => {
    const fileA = new File(["same-bytes"], "screenshot.png", { type: "image/png", lastModified: 1000 });
    const fileB = new File(["same-bytes"], "screenshot.png", { type: "image/png", lastModified: 1005 });

    const fakeTransfer = {
      items: [
        { kind: "file", getAsFile: () => fileA },
      ],
      files: [fileB],
    } as unknown as DataTransfer;

    const extracted = extractClipboardFiles(fakeTransfer);
    assert.equal(extracted.length, 1);

    const att1: ComposerAttachment = {
      id: "a1",
      kind: "image",
      name: "img1.png",
      mimeType: "image/png",
      sizeBytes: 12,
      previewUrl: "data:image/png;base64,QUJD",
      dataBase64: "QUJD",
    };
    const attDup: ComposerAttachment = {
      id: "a2",
      kind: "image",
      name: "copy.png",
      mimeType: "image/png",
      sizeBytes: 12,
      previewUrl: "data:image/png;base64,QUJD",
      dataBase64: "QUJD",
    };
    const att2: ComposerAttachment = {
      id: "a3",
      kind: "image",
      name: "img2.png",
      mimeType: "image/png",
      sizeBytes: 14,
      previewUrl: "data:image/png;base64,REVG",
      dataBase64: "REVG",
    };
    const merged = mergeUniqueComposerAttachments([att1], [attDup, att2]);
    assert.equal(merged.length, 2);
    assert.equal(merged[1].id, "a3");

    const comp = render(
      <I18nProvider>
        <AgentComposer
          value=""
          channels={[]}
          channelReadiness={{ ready: true, disabled: false, hint: null }}
          onChange={() => {}}
          onSubmit={() => {}}
          attachments={[att1, att2]}
        />
      </I18nProvider>
    );
    fireEvent.click(comp.getByTestId("composer-attachment-preview-a1"));
    assert.ok(comp.queryByTestId("image-lightbox-modal") !== null);
    assert.equal(comp.getByTestId("lightbox-zoom-label").textContent, "100%");
    fireEvent.click(comp.getByTestId("lightbox-zoom-in"));
    assert.equal(comp.getByTestId("lightbox-zoom-label").textContent, "125%");
    fireEvent.click(comp.getByTestId("lightbox-zoom-reset"));
    assert.equal(comp.getByTestId("lightbox-zoom-label").textContent, "100%");
    fireEvent.click(comp.getByTestId("lightbox-next"));
    assert.ok((comp.getByTestId("image-lightbox-modal").textContent || "").includes("img2.png"));
    fireEvent.click(comp.getByTestId("lightbox-close"));
    assert.ok(comp.queryByTestId("image-lightbox-modal") === null);

    cleanup();
    let closed = false;
    render(
      <ImageLightboxModal
        open={true}
        images={[{ src: "data:image/png;base64,QUJD", name: "direct.png" }]}
        onClose={() => {
          closed = true;
        }}
      />
    );
    await act(async () => {
      fireEvent.keyDown(window, { key: "Escape" });
    });
    assert.equal(closed, true);
  });

  await suite.test("Issue #1/#3/#4/#5（第 2 轮反馈）: 侧栏账号居中、大图按需读回与灯箱、结果坞横向悬停胶囊、用量面板净空波浪号与小于号", async () => {
    // A (#1): 折叠态 + 放大字号下，rail-account-btn 必须具备居中类 mx-auto 与 justify-center
    const rail = render(
      <I18nProvider>
        <DesktopActivityRail
          activeRoute="workbench"
          onNavigate={() => {}}
          expanded={false}
          fontSize={18}
        />
      </I18nProvider>
    );
    const accBtn = rail.getByTestId("rail-account-btn");
    assert.ok(accBtn.className.includes("mx-auto"), "折叠态账号按钮须水平居中对齐");
    assert.ok(accBtn.className.includes("justify-center"));
    assert.ok((accBtn.parentElement?.className || "").includes("items-center"));
    cleanup();

    // B (#5): AgentContextHud 极小用量（如 149 / 1.05M）不显示 ~ 或 <，低于 0.1% 直接显示 0.0%
    const pulse = render(
      <I18nProvider>
        <AgentContextHud
          modelLabel="glm-5.3-flash"
          maxContextTokens={1_048_576}
          events={[
            {
              seq: 1,
              kind: "message",
              payload: { role: "user", text: "你好，帮我查一下最近三个月合肥的数据情况" },
            },
          ]}
        />
      </I18nProvider>
    );
    fireEvent.click(pulse.getByTestId("pulse-pill-context"));
    const pulsePanel = pulse.getByTestId("pulse-panel-context");
    const pulseText = pulsePanel.textContent || "";
    assert.ok(pulseText.includes("0.0%"), "极小上下文比例应展示 0.0%");
    assert.ok(!pulseText.includes("~"), "用量面板极简模式严禁包含波浪号 ~");
    assert.ok(!pulseText.includes("<"), "用量面板极简模式严禁包含小于号 <");
    fireEvent.click(pulse.getByTestId("pulse-mode-btn-pro"));
    const proPulseText = pulse.getByTestId("pulse-panel-context").textContent || "";
    assert.ok(proPulseText.includes("0.0%"), "详细模式极小上下文比例应展示 0.0%");
    assert.ok(!proPulseText.includes("~"), "用量面板详细模式严禁包含波浪号 ~");
    assert.ok(!proPulseText.includes("<"), "用量面板详细模式严禁包含小于号 <");
    fireEvent.click(pulse.getByTestId("pulse-mode-btn-minimal"));
    cleanup();

    // C (#3): toWireAttachments 绝不向外提交 attachment_id
    const wireOut = toWireAttachments([
      {
        id: "local-1",
        kind: "image",
        name: "shot.png",
        mimeType: "image/png",
        sizeBytes: 4_000_000,
        dataBase64: "iVBORw0KGgo=",
      },
    ]);
    assert.equal("attachment_id" in wireOut[0], false);

    // D (#3 & #4): 历史用户气泡仅含 attachment_id 且无 data_base64 时，按需调用 readSessionAttachment 并渲染缩略图与灯箱；
    // 且当面板进入 split 结果坞模式时渲染带 cds-split-pill-horizontal 的横向拖拽分割条。
    const loadedPngB64 =
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    const readCalls: Array<{ sessionId: string; attachmentId: string }> = [];
    const baseBridge = createWorkbenchTestDesktopShellBridge();
    const fakeAgentBridge: DesktopAgentBridge = {
      ...(baseBridge.agent as unknown as DesktopAgentBridge),
      sessionsList: async () => [
        {
          session_id: "sess-att-1",
          title: "大图会话",
          created_at: "2026-12-04T00:00:00Z",
          updated_at: "2026-12-04T00:00:00Z",
          run_ids: ["run-1"],
        },
      ],
      runsList: async () => [
        {
          run_id: "run-1",
          status: "completed",
          started_at: "2026-12-04T00:00:00Z",
          ended_at: "2026-12-04T00:00:01Z",
          steps: 0,
        },
      ],
      sessionWork: async () => [],
      sessionWorkspaceState: async () => ({
        session_id: "sess-att-1",
        working_aoi: null,
        active_batch_id: "batch-split-1",
        active_resource_id: "science.sentinel-1.standard.v1",
        active_source_label: "Sentinel-1",
        last_search_query: null,
        synced_map_layers: [],
      }),
      channelsGet: async () => [
        {
          id: "official",
          protocol: "openai_chat",
          base_url: "https://example.invalid",
          model: "glm-5.3-flash",
          models: [{ id: "glm-5.3-flash", label: "glm-5.3-flash", reasoning_modes: [] }],
          key_ready: true,
          is_default: true,
        } as any,
      ],
      permissionModeGet: async () => ({ effective: "confirm_changes", global_default: "confirm_changes" } as any),
      activityStatus: async () => ({ busy: false, active_runs: 0, queued_tasks: 0, running_tasks: 0, pausing_tasks: 0 } as any),
      workspacesList: async () => [],
      streamPoll: async () => ({
        cursor: 2,
        events: [
          {
            seq: 1,
            kind: "message",
            payload: {
              role: "user",
              run_id: "run-1",
              text: "请帮我看看截图",
              context: {
                attachments: [
                  {
                    kind: "image",
                    name: "big-shot.png",
                    mime_type: "image/png",
                    size_bytes: 3_600_000,
                    attachment_id: "att-big-1",
                  },
                ],
              },
            },
          },
          {
            seq: 2,
            kind: "conclusion",
            payload: { run_id: "run-1", text: "已收到图片。", claims: [] },
          },
        ],
      }),
      readSessionAttachment: async (sessionId, attachmentId) => {
        readCalls.push({ sessionId, attachmentId });
        return { mime_type: "image/png", data_base64: loadedPngB64 };
      },
    };
    registerTestDesktopShellBridge({
      ...baseBridge,
      agent: fakeAgentBridge as any,
    });

    window.location.hash = "#/agent";
    const wb = render(
      <I18nProvider>
        <DesktopAgentWorkbench
          openSessionId="sess-att-1"
          panelOpen={true}
          onPanelOpenChange={() => {}}
          activeBatchScenes={[
            {
              scene_id: "s1-scene-1",
              display_name: "S1_SCENE_1",
              acquisition_datetime: "2026-10-01T00:00:00Z",
            } as any,
          ]}
          activeBatchTotalCount={1}
        />
      </I18nProvider>
    );

    const previewBtn = await waitFor(() => wb.getByTestId("user-msg-image-preview-0"));
    assert.deepEqual(readCalls, [{ sessionId: "sess-att-1", attachmentId: "att-big-1" }]);
    const imgEl = previewBtn.querySelector("img") as HTMLImageElement;
    assert.ok(Boolean(imgEl));
    assert.ok(imgEl.src.startsWith("data:image/png;base64,"));

    fireEvent.click(previewBtn);
    await waitFor(() => assert.ok(wb.queryByTestId("image-lightbox-modal") !== null));
    fireEvent.click(wb.getByTestId("lightbox-close"));

    fireEvent.click(wb.getByTestId("agent-panel-tab-results"));
    fireEvent.click(wb.getByTestId("agent-panel-tab-map"));
    const resizeHandle = await waitFor(() => wb.getByTestId("agent-dock-resize-handle"));
    assert.ok(resizeHandle.querySelector('[data-testid="cds-split-pill-horizontal"]') !== null);
  });

  await suite.test("Agent vertical and horizontal splitters tear down drag state cleanly on blur, lostpointercapture, pointercancel, and unmount", async () => {
    const prevInnerWidth = window.innerWidth;
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1280 });
    try {
      const base = createWorkbenchTestDesktopShellBridge();
      const agent = {
        sessionsList: async () => [
          {
            session_id: "sess-split-teardown",
            title: "Splitter teardown",
            created_at: "2026-10-01T00:00:00Z",
            updated_at: "2026-10-01T00:00:00Z",
            run_ids: [],
          },
        ],
        sessionsCreate: async () => ({
          session_id: "sess-split-teardown",
          title: "Splitter teardown",
          created_at: "2026-10-01T00:00:00Z",
          updated_at: "2026-10-01T00:00:00Z",
          run_ids: [],
        }),
        runsList: async () => [],
        runsEvents: async () => [],
        subscribeRunEvents: async () => () => {},
      } as unknown as DesktopAgentBridge;
      registerTestDesktopShellBridge({ ...base, agent });

      const view = render(
        <I18nProvider>
          <DesktopAgentWorkbench openSessionId="sess-split-teardown" panelOpen={true} />
        </I18nProvider>
      );

      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-panel-tab-results") !== null);
      });
      fireEvent.click(view.getByTestId("agent-panel-tab-results"));
      fireEvent.click(view.getByTestId("agent-panel-tab-map"));
      const dockHandle = await waitFor(() => view.getByTestId("agent-dock-resize-handle"));
      const dockColumn = dockHandle.parentElement as HTMLElement;
      dockColumn.getBoundingClientRect = () =>
        ({ top: 0, left: 0, right: 600, bottom: 600, width: 600, height: 600, x: 0, y: 0, toJSON() {} } as DOMRect);

      const verticalHandle = view.getAllByRole("separator").find(
        (el) => el.getAttribute("aria-orientation") === "vertical"
      ) as HTMLElement;
      assert.ok(verticalHandle !== undefined, "vertical splitter must render");

      const verticalPill = () => verticalHandle.querySelector(".cds-split-pill") as HTMLElement;
      const dockPill = () => dockHandle.querySelector('[data-testid="cds-split-pill-horizontal"]') as HTMLElement;

      // 1. Vertical splitter: blur, lostpointercapture, pointercancel
      const beginVertical = () => {
        fireEvent.pointerDown(verticalHandle, { button: 0, clientX: 500, pointerId: 11 });
        assert.equal(document.body.style.cursor, "col-resize");
        assert.equal(document.body.style.userSelect, "none");
        assert.ok(verticalPill().className.includes("is-dragging"));
      };
      beginVertical();
      window.dispatchEvent(new Event("blur"));
      await waitFor(() => assert.equal(verticalPill().className.includes("is-dragging"), false));
      assert.equal(document.body.style.cursor, "");
      assert.equal(document.body.style.userSelect, "");

      beginVertical();
      verticalHandle.dispatchEvent(new Event("lostpointercapture"));
      await waitFor(() => assert.equal(verticalPill().className.includes("is-dragging"), false));
      assert.equal(document.body.style.cursor, "");
      assert.equal(document.body.style.userSelect, "");

      beginVertical();
      window.dispatchEvent(new Event("pointercancel"));
      await waitFor(() => assert.equal(verticalPill().className.includes("is-dragging"), false));
      assert.equal(document.body.style.cursor, "");
      assert.equal(document.body.style.userSelect, "");

      // 2. Horizontal dock splitter: blur, lostpointercapture, pointercancel
      const beginDock = () => {
        fireEvent.pointerDown(dockHandle, { button: 0, clientY: 320, pointerId: 12 });
        assert.equal(document.body.style.cursor, "row-resize");
        assert.equal(document.body.style.userSelect, "none");
        assert.ok(dockPill().className.includes("is-dragging"));
      };
      beginDock();
      window.dispatchEvent(new Event("blur"));
      await waitFor(() => assert.equal(dockPill().className.includes("is-dragging"), false));
      assert.equal(document.body.style.cursor, "");
      assert.equal(document.body.style.userSelect, "");

      beginDock();
      dockHandle.dispatchEvent(new Event("lostpointercapture"));
      await waitFor(() => assert.equal(dockPill().className.includes("is-dragging"), false));
      assert.equal(document.body.style.cursor, "");
      assert.equal(document.body.style.userSelect, "");

      beginDock();
      window.dispatchEvent(new Event("pointercancel"));
      await waitFor(() => assert.equal(dockPill().className.includes("is-dragging"), false));
      assert.equal(document.body.style.cursor, "");
      assert.equal(document.body.style.userSelect, "");

      // 3. Unmount mid-drag cleans up body styles and listeners cleanly
      beginDock();
      view.unmount();
      assert.equal(document.body.style.cursor, "");
      assert.equal(document.body.style.userSelect, "");
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: prevInnerWidth });
    }
  });

  await suite.test("docked agent-split grid track collapses with the side panel during drag and re-expands on pull-back", async () => {
    const prevInnerWidth = window.innerWidth;
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1440 });
    try {
      const view = render(
        <I18nProvider>
          <DesktopAgentWorkbench openSessionId="sess-grid-collapse" panelOpen={true} />
        </I18nProvider>
      );

      const splitEl = await waitFor(() => view.container.querySelector(".agent-split") as HTMLElement);
      const asideEl = await waitFor(() => view.container.querySelector("aside.side-panel") as HTMLElement);
      const separator = await waitFor(() => view.container.querySelector('[role="separator"][aria-orientation="vertical"]') as HTMLElement);

      assert.equal(splitEl.style.gridTemplateColumns, "minmax(0, 1fr) auto auto");
      assert.equal(asideEl.getAttribute("data-panel-collapsed"), "false");
      assert.notEqual(asideEl.style.width, "0px");

      // Drag right past < 180px collapse threshold
      fireEvent.pointerDown(separator, { button: 0, clientX: 800, pointerId: 21 });
      fireEvent.pointerMove(window, { clientX: 1400, pointerId: 21 });

      await waitFor(() => assert.equal(asideEl.getAttribute("data-panel-collapsed"), "true"));
      assert.equal(splitEl.style.gridTemplateColumns, "minmax(0, 1fr) auto auto");
      assert.equal(asideEl.style.width, "0px");
      assert.ok(separator.className.includes("w-0"));

      // Pull back >= 180px before pointerup -> re-expands smoothly
      fireEvent.pointerMove(window, { clientX: 800, pointerId: 21 });
      await waitFor(() => assert.equal(asideEl.getAttribute("data-panel-collapsed"), "false"));
      assert.notEqual(asideEl.style.width, "0px");
      assert.ok(separator.className.includes("w-2"));

      fireEvent.pointerUp(window, { clientX: 800, pointerId: 21 });
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: prevInnerWidth });
    }
  });
});
