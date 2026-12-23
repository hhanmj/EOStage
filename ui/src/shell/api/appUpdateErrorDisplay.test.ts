import assert from "node:assert/strict";
import test from "node:test";

import {
  formatAppUpdateDiagnosticText,
  parseAppUpdateError,
  resolveAppUpdateErrorDisplay,
  type AppUpdateErrorMessageKey,
} from "./appUpdateUi.ts";

const MESSAGES: Record<AppUpdateErrorMessageKey, string> = {
  "shell.appUpdate.downloadFailed": "下载或启动安装程序失败，请尝试前往发布页手动下载。",
  "shell.appUpdate.downloadCancelled": "已取消下载，可随时重试。",
  "shell.appUpdate.downloadStalled": "下载连接长时间无响应，请检查网络或前往发布页手动下载。",
  "shell.appUpdate.errorDnsPoisoned": "检测到网络 DNS 解析异常，请检查系统代理或 VPN 设置后重试，也可前往发布页手动下载。",
  "shell.appUpdate.errorProxyInvalid": "代理地址配置无效，请在设置中检查网络代理格式（支持 HTTP / HTTPS / SOCKS5）。",
  "shell.appUpdate.errorProxyUnreachable": "无法连接到当前网络代理，请确认代理客户端已运行，或切换为直连模式后重试。",
  "shell.appUpdate.errorTlsHandshake": "安全连接（TLS）握手失败，请检查系统时间、代理证书设置或稍后重试。",
  "shell.appUpdate.errorSha256Mismatch": "安装包完整性校验未通过，文件可能已损坏或传输异常，请重新下载。",
  "shell.appUpdate.errorInstallerLockedByAv": "安装程序被系统安全软件暂时占用，请稍候片刻后重试，或前往发布页手动安装。",
  "shell.appUpdate.errorDiskSpaceInsufficient": "本地磁盘可用空间不足，请清理空间后重新下载更新。",
  "shell.appUpdate.errorDownloadTimeout": "下载连接超时，请检查网络后重试，或前往发布页手动下载。",
  "shell.appUpdate.errorHttpError": "发布服务器返回异常状态，请稍后重试或前往发布页手动下载。",
  "shell.appUpdate.errorSsrfBlocked": "安全策略阻止了异常内网地址连接，请检查本地 hosts 或代理配置。",
};

const translate = (key: AppUpdateErrorMessageKey) => MESSAGES[key];

test("parseAppUpdateError extracts structured payload from ShellError.update_error", () => {
  const err = {
    code: "UPDATE_INSTALLER_LOCKED_BY_AV",
    message_key: "application_service.invalid_request",
    update_error: {
      code: "UPDATE_INSTALLER_LOCKED_BY_AV",
      stage: "install",
      userHint: "安装程序被占用",
      technicalDetail: "UPDATE_INSTALLER_LOCKED_BY_AV: os_error=Some(32)",
      mirror: "gitcode",
      proxyMode: "auto",
    },
  };
  const parsed = parseAppUpdateError(err);
  assert.deepEqual(parsed, {
    code: "UPDATE_INSTALLER_LOCKED_BY_AV",
    stage: "install",
    userHint: "安装程序被占用",
    technicalDetail: "UPDATE_INSTALLER_LOCKED_BY_AV: os_error=Some(32)",
    mirror: "gitcode",
    proxyMode: "auto",
  });
});

test("parseAppUpdateError extracts JSON structured payload from ShellError.context", () => {
  const err = {
    code: "UPDATE_DNS_POISONED_OR_LOOPBACK",
    context: JSON.stringify({
      code: "UPDATE_DNS_POISONED_OR_LOOPBACK",
      stage: "connect",
      technicalDetail: "UPDATE_DNS_POISONED_OR_LOOPBACK: github.com -> 0.0.0.0",
      mirror: "github",
      proxyMode: "direct",
    }),
  };
  const parsed = parseAppUpdateError(err);
  assert.equal(parsed?.code, "UPDATE_DNS_POISONED_OR_LOOPBACK");
  assert.equal(parsed?.stage, "connect");
  assert.equal(parsed?.mirror, "github");
  assert.equal(parsed?.proxyMode, "direct");
});

test("resolveAppUpdateErrorDisplay maps every Slice 1 error code to localized actionable text", () => {
  const cases: Array<[string, AppUpdateErrorMessageKey]> = [
    ["UPDATE_DNS_POISONED_OR_LOOPBACK", "shell.appUpdate.errorDnsPoisoned"],
    ["UPDATE_PROXY_INVALID", "shell.appUpdate.errorProxyInvalid"],
    ["UPDATE_PROXY_UNREACHABLE", "shell.appUpdate.errorProxyUnreachable"],
    ["UPDATE_TLS_HANDSHAKE_FAILED", "shell.appUpdate.errorTlsHandshake"],
    ["UPDATE_SHA256_MISMATCH", "shell.appUpdate.errorSha256Mismatch"],
    ["UPDATE_INSTALLER_LOCKED_BY_AV", "shell.appUpdate.errorInstallerLockedByAv"],
    ["UPDATE_DISK_SPACE_INSUFFICIENT", "shell.appUpdate.errorDiskSpaceInsufficient"],
    ["UPDATE_DOWNLOAD_TIMEOUT", "shell.appUpdate.errorDownloadTimeout"],
    ["UPDATE_DOWNLOAD_HTTP_ERROR", "shell.appUpdate.errorHttpError"],
    ["SSRF_FORBIDDEN_RESOLVED_IP", "shell.appUpdate.errorSsrfBlocked"],
  ];
  for (const [code, expectedKey] of cases) {
    const resolved = resolveAppUpdateErrorDisplay(
      { update_error: { code, stage: "connect", technicalDetail: `${code}: detail` } },
      translate
    );
    assert.equal(resolved.text, MESSAGES[expectedKey], `mismatch for ${code}`);
    assert.equal(resolved.diagnostic?.code, code);
  }
});

test("resolveAppUpdateErrorDisplay uses localized fallback for APP_UPDATE_INSTALL_FAILED and preserves diagnostics", () => {
  const enFallback = "Download or installer launch failed. Please retry or download manually from the release page.";
  const jaFallback = "ダウンローダーまたはインストーラーの起動に失敗しました。再試行するかリリースページから手動でダウンロードしてください。";
  const err = {
    code: "APP_UPDATE_INSTALL_FAILED",
    update_error: {
      code: "APP_UPDATE_INSTALL_FAILED",
      stage: "download",
      userHint: "下载或启动安装程序失败，请重试或前往发布页手动下载。",
      technicalDetail: "UPDATE_TRUNCATED_DOWNLOAD: unexpected EOF",
      mirror: "github",
      proxyMode: "auto",
    },
  };

  const enResolved = resolveAppUpdateErrorDisplay(err, (key) =>
    key === "shell.appUpdate.downloadFailed" ? enFallback : MESSAGES[key]
  );
  assert.equal(enResolved.text, enFallback);
  assert.equal(enResolved.diagnostic?.code, "APP_UPDATE_INSTALL_FAILED");
  assert.equal(enResolved.diagnostic?.technicalDetail, "UPDATE_TRUNCATED_DOWNLOAD: unexpected EOF");
  assert.equal(enResolved.diagnostic?.mirror, "github");
  assert.equal(enResolved.diagnostic?.proxyMode, "auto");

  const jaResolved = resolveAppUpdateErrorDisplay(err, (key) =>
    key === "shell.appUpdate.downloadFailed" ? jaFallback : MESSAGES[key]
  );
  assert.equal(jaResolved.text, jaFallback);
  assert.equal(jaResolved.diagnostic?.code, "APP_UPDATE_INSTALL_FAILED");
  assert.equal(jaResolved.diagnostic?.technicalDetail, "UPDATE_TRUNCATED_DOWNLOAD: unexpected EOF");

  // Unknown future error codes must also stay localized instead of surfacing backend Chinese userHint.
  const unknownResolved = resolveAppUpdateErrorDisplay(
    {
      update_error: {
        code: "UPDATE_FUTURE_UNMAPPED_CODE",
        stage: "download",
        userHint: "未本地化的后端中文提示",
        technicalDetail: "UPDATE_FUTURE_UNMAPPED_CODE: detail",
      },
    },
    (key) => (key === "shell.appUpdate.downloadFailed" ? enFallback : MESSAGES[key])
  );
  assert.equal(unknownResolved.text, enFallback);
  assert.equal(unknownResolved.diagnostic?.code, "UPDATE_FUTURE_UNMAPPED_CODE");
});

test("formatAppUpdateDiagnosticText formats structured fields for one-click copy", () => {
  const text = formatAppUpdateDiagnosticText({
    code: "UPDATE_PROXY_UNREACHABLE",
    stage: "connect",
    mirror: "gitcode",
    proxyMode: "manual",
    technicalDetail: "proxy connect refused",
  });
  assert.equal(
    text,
    "Code: UPDATE_PROXY_UNREACHABLE\nStage: connect\nMirror: gitcode\nProxyMode: manual\nDetail: proxy connect refused"
  );
});
