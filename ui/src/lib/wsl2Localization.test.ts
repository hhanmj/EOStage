import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { KNOWN_WSL2_ERROR_CODES } from "../shell/api/wsl2Runtime.ts";
import { settings as zhSettings } from "../i18n/locales/zh-CN/settings.ts";
import { settings as enSettings } from "../i18n/locales/en/settings.ts";
import { settings as jaSettings } from "../i18n/locales/ja/settings.ts";
import {
  WSL2_DISTRO_STATE_KEYS,
  WSL2_LOCALIZED_BLOCKER_CODES,
  WSL2_SANDBOX_STATE_KEYS,
  formatWsl2BlockerMessage,
  formatWsl2DistroStateLabel,
  formatWsl2SandboxStateLabel,
  formatWsl2WarningMessage,
} from "./wsl2Localization.ts";

function lookupKey(root: unknown, dottedKey: string): string | undefined {
  const parts = dottedKey.split(".");
  let cur: unknown = root;
  for (const part of parts) {
    if (!cur || typeof cur !== "object") return undefined;
    cur = (cur as Record<string, unknown>)[part];
  }
  return typeof cur === "string" ? cur : undefined;
}

function makeTranslator(dict: unknown) {
  return (key: string, params?: Record<string, string | number>): string => {
    const raw = lookupKey({ settings: dict }, key);
    assert.ok(raw && raw.trim().length > 0, `missing i18n key: ${key}`);
    return raw.replace(/\{(\w+)\}/g, (_m, name) => String(params?.[name] ?? `{${name}}`));
  };
}

describe("wsl2Localization parity and coverage", () => {
  const locales = [
    { name: "zh-CN", dict: zhSettings },
    { name: "en", dict: enSettings },
    { name: "ja", dict: jaSettings },
  ] as const;

  it("covers all 27 KNOWN_WSL2_ERROR_CODES plus extra Rust/UI codes in WSL2_LOCALIZED_BLOCKER_CODES", () => {
    const localizedSet = new Set<string>(WSL2_LOCALIZED_BLOCKER_CODES);
    for (const code of KNOWN_WSL2_ERROR_CODES) {
      assert.equal(localizedSet.has(code), true, `missing localized entry for ${code}`);
    }
    for (const extra of [
      "WSL2_INVALID_DISTRO_NAME",
      "WSL2_TRANSPORT_INIT",
      "WSL2_INVALID_INSTALL_DIR",
      "WSL2_INVALID_RUN_ID",
      "LOCAL_WSL2_REQUIRES_WSL2_RUNNER",
    ]) {
      assert.equal(localizedSet.has(extra), true, `missing extra code ${extra}`);
    }
  });

  it("localizes every distro state, sandbox state, blocker code, warning, and browse aria label across zh-CN/en/ja", () => {
    for (const loc of locales) {
      const t = makeTranslator(loc.dict);
      assert.ok(t("settings.remoteCompute.wsl2.browseInstallDirAria").length > 0);
      assert.ok(t("settings.remoteCompute.wsl2.browseOfflineArchiveAria").length > 0);
      assert.ok(t("settings.remoteCompute.wsl2.diagnosticCodeLabel").length > 0);

      for (const state of WSL2_DISTRO_STATE_KEYS) {
        const label = formatWsl2DistroStateLabel(state, t);
        assert.ok(label.length > 0);
        assert.equal(label.includes("not_installed"), false, `${loc.name} leaked not_installed`);
        assert.equal(label.includes("unavailable"), false, `${loc.name} leaked unavailable`);
      }

      for (const state of WSL2_SANDBOX_STATE_KEYS) {
        const label = formatWsl2SandboxStateLabel(state, t);
        assert.ok(label.length > 0);
        assert.equal(label.includes("unavailable"), false, `${loc.name} leaked sandbox unavailable`);
      }

      for (const code of WSL2_LOCALIZED_BLOCKER_CODES) {
        const formatted = formatWsl2BlockerMessage(`${code}: raw detail`, t, "EOStage-ISCE3");
        assert.equal(formatted.code, code);
        assert.equal(
          formatted.message.includes(code),
          false,
          `${loc.name} blocker message should not shout raw code ${code}: ${formatted.message}`,
        );
      }

      const warn = formatWsl2WarningMessage("wsl2_unconfined_warning: bwrap missing", t);
      assert.equal(warn.code, "wsl2_unconfined_warning");
      assert.equal(warn.message.includes("wsl2_unconfined_warning"), false);

      const gpuWarn = formatWsl2WarningMessage("GPU passthrough unavailable; falling back to CPU mode.", t);
      assert.equal(gpuWarn.code, "gpu_fallback_cpu");
      assert.notEqual(gpuWarn.message, gpuWarn.raw);
      if (loc.name !== "en") {
        assert.equal(gpuWarn.message.includes("falling back to CPU mode"), false);
      }
      assert.equal(gpuWarn.raw, "GPU passthrough unavailable; falling back to CPU mode.");

      const wsl1Warn = formatWsl2WarningMessage("WSL default version is 1; switch to WSL2.", t);
      assert.equal(wsl1Warn.code, "wsl_default_version_1");
      assert.notEqual(wsl1Warn.message, wsl1Warn.raw);
      if (loc.name !== "en") {
        assert.equal(wsl1Warn.message.includes("WSL default version is 1"), false);
      }
      assert.equal(wsl1Warn.raw, "WSL default version is 1; switch to WSL2.");

      const wsl2CodeWarn = formatWsl2WarningMessage("WSL2_EXT4_LOW_DISK: 1.2GB left", t);
      assert.equal(wsl2CodeWarn.code, "WSL2_EXT4_LOW_DISK");
      assert.equal(wsl2CodeWarn.message.includes("WSL2_EXT4_LOW_DISK"), false);

      const unknownBlocker = formatWsl2BlockerMessage("WSL2_FUTURE_CODE: boom", t, "EOStage-ISCE3");
      assert.equal(unknownBlocker.code, "WSL2_FUTURE_CODE");
      assert.equal(unknownBlocker.message.includes("WSL2_FUTURE_CODE"), false);
    }
  });

  it("uses truthful rollback-attempt wording for WSL2_POST_IMPORT_VERIFY_FAILED across all 3 locales", () => {
    const tZh = makeTranslator(zhSettings);
    const tEn = makeTranslator(enSettings);
    const tJa = makeTranslator(jaSettings);
    assert.ok(tZh("settings.remoteCompute.wsl2.blockers.WSL2_POST_IMPORT_VERIFY_FAILED").includes("尝试回滚"));
    assert.ok(tEn("settings.remoteCompute.wsl2.blockers.WSL2_POST_IMPORT_VERIFY_FAILED").includes("attempted"));
    assert.ok(tJa("settings.remoteCompute.wsl2.blockers.WSL2_POST_IMPORT_VERIFY_FAILED").includes("試行"));
  });

  it("produces expected zh-CN labels for not_installed, unavailable, and WSL2_DISTRO_NOT_INSTALLED", () => {
    const tZh = makeTranslator(zhSettings);
    assert.equal(formatWsl2DistroStateLabel("not_installed", tZh), "未安装");
    assert.equal(formatWsl2DistroStateLabel("unavailable", tZh), "暂不可用");
    assert.equal(formatWsl2DistroStateLabel("available", tZh), "可用");
    assert.equal(formatWsl2DistroStateLabel("ready", tZh), "已就绪");
    assert.equal(formatWsl2SandboxStateLabel("unavailable", tZh), "暂不可用");
    const distroMissing = formatWsl2BlockerMessage("WSL2_DISTRO_NOT_INSTALLED", tZh, "EOStage-ISCE3");
    assert.equal(
      distroMissing.message,
      "尚未安装专用发行版「EOStage-ISCE3」，请点击下方一键安装或导入离线镜像包。",
    );
  });

  it("falls back safely for unrecognized status tokens without echoing snake_case", () => {
    const tZh = makeTranslator(zhSettings);
    assert.equal(formatWsl2DistroStateLabel("future_weird_state", tZh), "未知状态");
    assert.equal(formatWsl2SandboxStateLabel("future_sandbox_mode", tZh), "暂不可用");
  });
});
