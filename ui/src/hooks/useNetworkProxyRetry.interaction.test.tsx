import "../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../test-utils/render-harness";
import { EmptyState } from "@/components/ui/EmptyState";
import { DownloadTaskRow } from "@/components/desktop/DownloadTaskRow";
import { useNetworkProxyRetry } from "@/hooks/useNetworkProxyRetry";
import { t } from "@/i18n";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { clearLastKnownNetworkSettingsForTests } from "@/lib/bridge";
import type { ApplicationTask } from "@/shell/api/types";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  clearLastKnownNetworkSettingsForTests();
});

function SearchFailureBannerHarness({
  resourceId,
  errorMessage,
  onRetry,
}: {
  resourceId: string;
  errorMessage: string;
  onRetry: () => void;
}) {
  const {
    canSwitchToSystemProxyAndRetry,
    switchingProxy,
    switchToSystemProxyAndRetry,
  } = useNetworkProxyRetry({
    enabled: true,
    context: {
      resourceId,
      errorText: errorMessage,
    },
    message: errorMessage,
  });

  return (
    <EmptyState
      kind="failed"
      size="page"
      title="检索未完成"
      description={errorMessage}
      primaryAction={{
        label: "重试",
        onClick: onRetry,
      }}
      secondaryAction={
        canSwitchToSystemProxyAndRetry
          ? {
              label: t("settings.network.switchChannelToSystemProxyAndRetry"),
              onClick: () => void switchToSystemProxyAndRetry(onRetry),
              disabled: switchingProxy,
              testId: "search-switch-proxy-retry-btn",
            }
          : undefined
      }
    />
  );
}

test("search failure banner shows one-click Switch to System Proxy & Retry on direct transport failure, persists single-channel override, and hides once switched", async () => {
  let persisted: Record<string, unknown> = {
    proxy_enabled: false,
    proxy_url: "",
    global_mode: "direct",
    source_overrides: {
      gee: "system",
      bhoonidhi: "system",
      public_data: "system",
      earthdata: "follow_global",
      cdse: "follow_global",
      usgs_m2m: "follow_global",
      dem: "follow_global",
      gacos: "follow_global",
      mpc: "follow_global",
      comet_licsar: "follow_global",
    },
    cache_enabled: true,
    cache_dir: "fixture-cache",
    cache_limit_mb: 1024,
    tianditu_token: "keep-token",
    asf_ssl_verify: true,
  };
  const savedPayloads: Record<string, unknown>[] = [];
  let retryCalls = 0;

  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      getNetworkSettings: async () => ({ ...persisted }),
      saveNetworkSettings: async (settings: Record<string, unknown>) => {
        savedPayloads.push(settings);
        persisted = { ...settings };
        return settings;
      },
    },
  } as unknown as DesktopShellBridge);

  const view = render(
    <SearchFailureBannerHarness
      resourceId="science.sentinel-2.l2a.v1"
      errorMessage="tcp connect error: Connection reset by peer (dataspace.copernicus.eu)"
      onRetry={() => {
        retryCalls += 1;
      }}
    />,
  );

  const btn = await view.findByTestId("search-switch-proxy-retry-btn");
  assert.equal(btn.textContent, "切换该数据源为系统代理并重试");

  fireEvent.click(btn);

  await waitFor(() => {
    assert.equal(savedPayloads.length, 1);
    assert.equal(retryCalls, 1);
  });
  const savedOverrides = savedPayloads[0]!.source_overrides as Record<string, string>;
  assert.equal(savedOverrides.cdse, "system");
  assert.equal(savedOverrides.earthdata, "follow_global");
  assert.equal(savedPayloads[0]!.global_mode, "direct");
  assert.equal(savedPayloads[0]!.tianditu_token, "keep-token");

  // Once cdse is switched to system proxy, the button automatically hides without manual reload
  await waitFor(() => {
    assert.equal(view.queryByTestId("search-switch-proxy-retry-btn"), null);
  });
});

test("failed DownloadTaskRow card offers one-click Switch to System Proxy & Retry for direct transport failure, persists channel=system, and does NOT offer it for auth failures", async () => {
  let persisted: Record<string, unknown> = {
    proxy_enabled: false,
    proxy_url: "",
    global_mode: "direct",
    source_overrides: {
      gee: "system",
      bhoonidhi: "system",
      public_data: "system",
      earthdata: "follow_global",
      cdse: "follow_global",
      usgs_m2m: "follow_global",
      dem: "follow_global",
      gacos: "follow_global",
      mpc: "follow_global",
      comet_licsar: "follow_global",
    },
    cache_enabled: true,
    cache_dir: "fixture-cache",
    cache_limit_mb: 1024,
    tianditu_token: "",
    asf_ssl_verify: true,
  };
  const savedPayloads: Record<string, unknown>[] = [];
  let retryTaskCalls = 0;

  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      getNetworkSettings: async () => ({ ...persisted }),
      saveNetworkSettings: async (settings: Record<string, unknown>) => {
        savedPayloads.push(settings);
        persisted = { ...settings };
        return settings;
      },
      loadTaskPage: async () => ({
        ok: true,
        items: [],
        total_items: 1,
        page_index: 0,
        page_size: 50,
      }),
      loadTaskEventsPage: async () => ({
        ok: true,
        events: [],
        next_cursor: null,
      }),
    },
  } as unknown as DesktopShellBridge);

  const baseFailedTask: ApplicationTask = {
    task_id: "task-net-fail-1",
    name: "Sentinel-1 SLC 下载",
    provider: "asf",
    source_provider_id: "earthdata",
    dataset: "SENTINEL-1",
    category: "scene_download",
    status: "failed",
    created_at: "2026-12-22T00:00:00Z",
    updated_at: "2026-12-22T00:01:00Z",
    total_items: 1,
    completed_items: 0,
    failed_items_count: 1,
    done_bytes: 0,
    total_bytes: 1024,
    failure: {
      codes: ["DL005"],
      message_zh: "TLS 握手失败：连接超时 (asf.alaska.edu)",
    },
  } as unknown as ApplicationTask;

  // 1. Auth error (DL004 / 401) must NOT show the switch-to-proxy button
  const authFailedTask: ApplicationTask = {
    ...baseFailedTask,
    task_id: "task-auth-fail-1",
    failure: {
      codes: ["DL004"],
      message_zh: "HTTP 401 未授权：Earthdata 登录凭据无效",
    },
  };
  const authView = render(
    <DownloadTaskRow
      task={authFailedTask}
      compact
      onRetry={() => {
        retryTaskCalls += 1;
      }}
    />,
  );
  await waitFor(() => {
    assert.match(authView.container.textContent || "", /401/);
  });
  assert.equal(authView.queryByTestId("task-switch-proxy-retry-btn"), null);
  authView.unmount();

  // 2. Transport error (DL005 / TLS timeout) on direct channel (`earthdata`) shows button, updates earthdata -> system, and triggers retry immediately
  const netView = render(
    <DownloadTaskRow
      task={baseFailedTask}
      compact
      onRetry={() => {
        retryTaskCalls += 1;
      }}
    />,
  );

  const switchBtn = await netView.findByTestId("task-switch-proxy-retry-btn");
  assert.equal(switchBtn.textContent, "切换该数据源为系统代理并重试");
  fireEvent.click(switchBtn);

  await waitFor(() => {
    assert.equal(savedPayloads.length, 1);
    assert.equal(retryTaskCalls, 1);
  });
  const savedOverrides = savedPayloads[0]!.source_overrides as Record<string, string>;
  assert.equal(savedOverrides.earthdata, "system");
  assert.equal(savedOverrides.cdse, "follow_global");
});
