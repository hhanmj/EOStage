import assert from "node:assert/strict";
import test from "node:test";

import {
  formatUpdatePillLabel,
  formatUpdateProgressParts,
  formatUpdateProgressReadout,
  formatUpdateProgressSpeed,
  formatUpdateProgressTooltip,
  type AppUpdateDownloadProgress,
} from "./appUpdateUi.ts";

const TEMPLATES: Record<string, string> = {
  "shell.appUpdate.downloadingBtn": "正在下载校验…",
  "shell.appUpdate.phaseConnecting": "正在连接发布服务器…",
  "shell.appUpdate.phaseDownloading": "正在下载…",
  "shell.appUpdate.phaseDownloadingSize": "正在下载 {downloaded}",
  "shell.appUpdate.phaseDownloadingPct": "正在下载 {downloaded} / {total} ({percent}%)",
  "shell.appUpdate.phaseVerifying": "正在校验 SHA-256…",
  "shell.appUpdate.phaseInstalling": "正在启动安装程序…",
  "shell.appUpdate.pillLabel": "更新",
  "shell.appUpdate.pillDownloadingPct": "下载更新 {percent}%",
  "shell.appUpdate.pillConnecting": "连接中…",
  "shell.appUpdate.pillVerifying": "校验中…",
  "shell.appUpdate.pillInstalling": "安装中…",
  "shell.appUpdate.mirrorGitcode": "GitCode 国内镜像",
  "shell.appUpdate.mirrorGithub": "GitHub 官方源",
};

function translate(key: string, params?: Record<string, string | number>): string {
  const template = TEMPLATES[key] ?? key;
  return template.replace(/\{(\w+)\}/g, (_match, name: string) => String(params?.[name] ?? ""));
}

function progress(
  overrides: Partial<AppUpdateDownloadProgress> = {}
): AppUpdateDownloadProgress {
  return {
    version: "0.1.4",
    phase: "downloading",
    mirror: "gitcode",
    downloaded_bytes: 5_800_000,
    total_bytes: 20_200_000,
    speed_bytes_per_sec: 3_100_000,
    ...overrides,
  };
}

test("formatUpdateProgressParts separates the live rate from the size summary", () => {
  const parts = formatUpdateProgressParts(progress(), translate as never);
  assert.equal(parts.primary, "正在下载 5.5 MB / 19.3 MB (29%)");
  assert.equal(parts.speed, "3.0 MB/s");

  // Legacy combined readout stays intact for tooltips and the notification card.
  assert.equal(
    formatUpdateProgressReadout(progress(), translate as never),
    "正在下载 5.5 MB / 19.3 MB (29%) · 3.0 MB/s"
  );
});

test("formatUpdateProgressSpeed only reports a rate while actually downloading", () => {
  assert.equal(formatUpdateProgressSpeed(progress({ bytes_per_second: 2_100_000, speed_bytes_per_sec: null })), "2.0 MB/s");
  assert.equal(formatUpdateProgressSpeed(progress({ speed_bytes_per_sec: 0 })), null);
  assert.equal(formatUpdateProgressSpeed(progress({ speed_bytes_per_sec: null, bytes_per_second: null })), null);
  assert.equal(formatUpdateProgressSpeed(progress({ phase: "verifying" })), null);
  assert.equal(formatUpdateProgressSpeed(progress({ phase: "installing" })), null);
  assert.equal(formatUpdateProgressSpeed(progress({ phase: "connecting" })), null);
  assert.equal(formatUpdateProgressSpeed(null), null);

  const verifying = formatUpdateProgressParts(progress({ phase: "verifying" }), translate as never);
  assert.equal(verifying.primary, "正在校验 SHA-256…");
  assert.equal(verifying.speed, null);

  const fresh = formatUpdateProgressParts(null, translate as never);
  assert.equal(fresh.primary, "正在下载校验…");
  assert.equal(fresh.speed, null);
});

test("formatUpdatePillLabel stays a short status label and never carries the transfer rate", () => {
  const label = formatUpdatePillLabel(true, progress(), translate as never);
  assert.equal(label, "下载更新 29%");
  assert.ok(!label.includes("MB/s"), "the pill label must stay short; the rate lives in the tooltip");

  // Idle pill and unknown progress never show a rate either.
  assert.equal(formatUpdatePillLabel(false, progress(), translate as never), "更新");
  assert.equal(formatUpdatePillLabel(true, null, translate as never), "更新");
  assert.equal(
    formatUpdatePillLabel(true, progress({ phase: "connecting" }), translate as never),
    "连接中…"
  );
  assert.equal(
    formatUpdatePillLabel(true, progress({ phase: "verifying" }), translate as never),
    "校验中…"
  );
  assert.equal(
    formatUpdatePillLabel(true, progress({ phase: "installing" }), translate as never),
    "安装中…"
  );
});

test("formatUpdateProgressTooltip exposes the mirror source next to the readout", () => {
  assert.equal(
    formatUpdateProgressTooltip(progress(), translate as never),
    "正在下载 5.5 MB / 19.3 MB (29%) · 3.0 MB/s · GitCode 国内镜像"
  );
  assert.equal(
    formatUpdateProgressTooltip(progress({ mirror: "github", speed_bytes_per_sec: null }), translate as never),
    "正在下载 5.5 MB / 19.3 MB (29%) · GitHub 官方源"
  );
  assert.equal(
    formatUpdateProgressTooltip(progress({ mirror: null }), translate as never),
    "正在下载 5.5 MB / 19.3 MB (29%) · 3.0 MB/s"
  );
});