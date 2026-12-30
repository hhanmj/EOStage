import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { formatBridgeErrorValue } from "../lib/bridgeErrorFormat.ts";
import {
  ERROR_CODE_MAP,
  explainActionError,
  explainErrorCode,
  explainMessageKey,
  formatErrorWithCode,
  lookupErrorText,
  preferCodeExplanation,
} from "../shell/api/errorExplanations.ts";
import { MESSAGES } from "./locales.ts";

// Outputs of the pre-i18n literal tables, captured before they moved into the errors namespace.
type ParityFixture = {
  generic: string;
  explanations: Record<string, string>;
  bridge: Record<string, string>;
  messages: Array<string | null>;
  rows: Record<string, string[]>;
  bridgeCases: Array<{ input: unknown; context?: { dataset?: string }; output: string }>;
  explanationCases: Array<{ code: string; explain: string | null; format: string; action: string }>;
};
const fixture = JSON.parse(
  readFileSync(new URL("./errorsZhParity.fixture.json", import.meta.url), "utf8"),
) as ParityFixture;

const zh = MESSAGES["zh-CN"].errors;
const CJK = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/u;
const KANA = /[\p{Script=Hiragana}\p{Script=Katakana}]/u;

test("zh-CN error tables preserve the previous literal tables and add guest-access guidance", () => {
  const {
    login_required_for_paid_model,
    guest_rate_limited,
    guest_free_disabled,
    guest_free_unconfigured,
    guest_vision_unavailable,
    ACP_PROBE_FAILED,
    ACP_SESSION_START_FAILED,
    ACP_SESSION_PROMPT_FAILED,
    ACP_SESSION_CANCEL_FAILED,
    ACP_PERMISSION_RESPOND_FAILED,
    ACP_SESSION_CLOSE_FAILED,
    ACP_INSTALL_FAILED,
    ACP_NODE_RUNTIME_MISSING,
    ACP_SESSION_SET_MODEL_FAILED,
    ACP_QUESTION_RESPOND_FAILED,
    ACP_HISTORY_FAILED,
    ACP_SESSION_RESUME_FAILED,
    ...legacyExplanations
  } = zh.explanations;
  assert.deepEqual(legacyExplanations, fixture.explanations);
  const {
    login_required_for_paid_model: _loginRequired,
    guest_rate_limited: _guestRateLimited,
    guest_free_disabled: _guestFreeDisabled,
    guest_free_unconfigured: _guestFreeUnconfigured,
    guest_vision_unavailable: _guestVisionUnavailable,
    ACP_PROBE_FAILED: _acpProbeFailed,
    ACP_SESSION_START_FAILED: _acpSessionStartFailed,
    ACP_SESSION_PROMPT_FAILED: _acpSessionPromptFailed,
    ACP_SESSION_CANCEL_FAILED: _acpSessionCancelFailed,
    ACP_PERMISSION_RESPOND_FAILED: _acpPermissionRespondFailed,
    ACP_SESSION_CLOSE_FAILED: _acpSessionCloseFailed,
    ACP_INSTALL_FAILED: _acpInstallFailed,
    ACP_NODE_RUNTIME_MISSING: _acpNodeRuntimeMissing,
    ACP_SESSION_SET_MODEL_FAILED: _acpSessionSetModelFailed,
    ACP_QUESTION_RESPOND_FAILED: _acpQuestionRespondFailed,
    ACP_HISTORY_FAILED: _acpHistoryFailed,
    ACP_SESSION_RESUME_FAILED: _acpSessionResumeFailed,
    ...legacyErrorCodeMap
  } = ERROR_CODE_MAP;
  assert.deepEqual(legacyErrorCodeMap, fixture.explanations);
  assert.equal(login_required_for_paid_model, "该官方模型需要登录 EOStage 账号后使用");
  assert.equal(guest_rate_limited, "免费模型请求过于频繁（每分钟 15 次、每天 600 次），请稍后重试或登录账号");
  assert.equal(guest_free_disabled, "管理员暂时关闭了免费模型访问");
  assert.equal(guest_free_unconfigured, "免费模型访问尚未完成服务端配置");
  assert.equal(guest_vision_unavailable, "当前没有支持看图的免费模型，请登录 EOStage 账号或移除图片后再试");
  assert.equal(ACP_PROBE_FAILED, "本机 ACP Agent 握手探测失败，请检查可执行路径与登录状态");
  assert.equal(ACP_SESSION_START_FAILED, "启动本机 ACP Agent 会话失败，请确认工作区目录与适配器可用");
  assert.equal(ACP_SESSION_PROMPT_FAILED, "本机 ACP Agent 执行请求失败");
  assert.equal(ACP_SESSION_CANCEL_FAILED, "取消本机 ACP Agent 运行失败");
  assert.equal(ACP_PERMISSION_RESPOND_FAILED, "回传本机 ACP Agent 权限审批结果失败");
  assert.equal(ACP_SESSION_CLOSE_FAILED, "关闭本机 ACP Agent 会话失败");
  assert.equal(ACP_INSTALL_FAILED, "安装本机 ACP 适配器失败，请检查网络或 npm 权限后重试");
  assert.equal(ACP_NODE_RUNTIME_MISSING, "未检测到 Node.js / npm 运行时。请安装 Node.js LTS（nodejs.org）或执行 conda install -c conda-forge nodejs，完成后点击「重新扫描」");
  assert.equal(ACP_SESSION_SET_MODEL_FAILED, "切换本机 ACP 会话子模型失败");
  assert.equal(ACP_QUESTION_RESPOND_FAILED, "回传本机 ACP Agent 问题答复失败");
  assert.equal(ACP_HISTORY_FAILED, "读写本机 ACP 历史会话失败");
  assert.equal(ACP_SESSION_RESUME_FAILED, "恢复本机 ACP 历史会话失败");
  assert.equal(
    explainActionError({ code: "guest_vision_unavailable" }, "FALLBACK"),
    guest_vision_unavailable,
  );
  const {
    ASF_QUERY_INVALID,
    OPEN_SCIENCE_INVALID_REQUEST,
    OPEN_SCIENCE_UNSUPPORTED_REPO,
    OPEN_SCIENCE_BLOCKED_URL,
    OPEN_SCIENCE_UPSTREAM_ERROR,
    BOUNDARY_PROVIDER_UNAVAILABLE,
    BOUNDARY_PROVIDER_HTTP_ERROR,
    BOUNDARY_PROVIDER_RATE_LIMITED,
    BOUNDARY_PROVIDER_NON_DATA_RESPONSE,
    BOUNDARY_PROVIDER_CONFIGURATION_INVALID,
    V3_STORE_SCHEMA_NEWER,
    STORE_SCHEMA_NEWER,
    LICSAR_JASMIN_UNAVAILABLE,
    LICSAR_UPSTREAM_NOT_FOUND,
    LICSAR_UPSTREAM_TIMEOUT,
    LICSAR_TRACK_DISCOVERY_FAILED,
    ...bridge
  } = zh.bridge;
  assert.deepEqual(bridge, fixture.bridge);
  assert.equal(ASF_QUERY_INVALID, "当前 SAR 检索条件无效，请检查当前数据集的筛选条件。");
  assert.equal(OPEN_SCIENCE_INVALID_REQUEST, "开放科学检索条件或参数无效，请检查关键词、时间范围、空间范围或标识符后重试。");
  assert.equal(OPEN_SCIENCE_UNSUPPORTED_REPO, "当前 DOI 或数据集链接暂不支持自动解析文件清单（目前支持 Zenodo 与 Figshare）。");
  assert.equal(OPEN_SCIENCE_BLOCKED_URL, "开放科学数据源或文件链接未通过安全校验，请求已安全停止。");
  assert.equal(OPEN_SCIENCE_UPSTREAM_ERROR, "开放科学数据源服务暂时不可用或返回了异常响应，请检查网络与代理设置后稍后重试。");
  assert.ok(BOUNDARY_PROVIDER_UNAVAILABLE.trim().length > 0);
  assert.ok(BOUNDARY_PROVIDER_HTTP_ERROR.trim().length > 0);
  assert.ok(BOUNDARY_PROVIDER_RATE_LIMITED.trim().length > 0);
  assert.ok(BOUNDARY_PROVIDER_NON_DATA_RESPONSE.trim().length > 0);
  assert.ok(BOUNDARY_PROVIDER_CONFIGURATION_INVALID.trim().length > 0);
  assert.ok(V3_STORE_SCHEMA_NEWER.trim().length > 0);
  assert.equal(STORE_SCHEMA_NEWER, V3_STORE_SCHEMA_NEWER);
  assert.ok(LICSAR_JASMIN_UNAVAILABLE.includes("COMET-LiCSAR"));
  assert.ok(LICSAR_UPSTREAM_NOT_FOUND.includes("COMET-LiCSAR"));
  assert.ok(!LICSAR_UPSTREAM_NOT_FOUND.includes("代理"));
  assert.ok(LICSAR_UPSTREAM_TIMEOUT.includes("COMET-LiCSAR"));
  assert.ok(LICSAR_TRACK_DISCOVERY_FAILED.includes("CMR"));
  assert.equal(Object.keys(zh.explanations).length, 47);
  assert.equal(Object.keys(zh.bridge).length, 273);
});

test("zh-CN explainErrorCode, formatErrorWithCode and explainActionError match previous output for every code", () => {
  for (const item of fixture.explanationCases) {
    assert.equal(explainErrorCode(item.code), item.explain, `explainErrorCode(${item.code})`);
    assert.equal(formatErrorWithCode(item.code), item.format, `formatErrorWithCode(${item.code})`);
    assert.equal(explainActionError({ code: item.code }, "FALLBACK"), item.action, `explainActionError(${item.code})`);
  }
});

test("zh-CN formatBridgeErrorValue matches previous output for every code and message shape", () => {
  for (const [code, outputs] of Object.entries(fixture.rows)) {
    fixture.messages.forEach((error, index) => {
      const expected = outputs[index] === "@friendly"
        ? fixture.bridge[code]
        : outputs[index] === "@message"
          ? error
          : outputs[index] === "@generic"
            ? fixture.generic
            : outputs[index];
      const input = error === null ? { code } : { code, error };
      assert.equal(formatBridgeErrorValue(input), expected, `${code} with ${JSON.stringify(error)}`);
    });
  }
  for (const item of fixture.bridgeCases) {
    // Error instances serialize to {}; their branches are asserted separately below.
    if (item.input && typeof item.input === "object" && Object.keys(item.input).length === 0) continue;
    assert.equal(formatBridgeErrorValue(item.input, item.context), item.output, JSON.stringify(item));
  }
});

test("zh-CN parity covers the special branches and Error inputs", () => {
  assert.equal(formatBridgeErrorValue(new Error("NoneType object has no attribute model_dump")), "当前结果缺少场景覆盖范围，请重新检索后重试。");
  assert.equal(formatBridgeErrorValue(new Error("model_dump failed")), "数据读取失败，请重新选择当前项目或研究区后重试。");
  assert.equal(formatBridgeErrorValue(new Error("something else")), fixture.generic);
  assert.equal(formatBridgeErrorValue({ code: "ASF_QUERY_INVALID" }, { dataset: "SLC-BURST" }), "当前 Burst 检索条件无效，请检查时间、AOI 和筛选参数后重试。");
});

test("en and ja carry every error code with non-empty, translated text", () => {
  for (const locale of ["en", "ja"] as const) {
    const errors = MESSAGES[locale].errors;
    for (const table of ["explanations", "bridge", "bridgeText"] as const) {
      const source = zh[table] as Record<string, string>;
      const translated = errors[table] as Record<string, string>;
      assert.deepEqual(Object.keys(translated).sort(), Object.keys(source).sort(), `${locale}.${table} keys`);
      for (const [code, text] of Object.entries(source)) {
        const value = translated[code];
        assert.ok(value?.trim(), `${locale}.${table}.${code} is empty`);
        assert.notEqual(value, text, `${locale}.${table}.${code} is untranslated`);
        if (locale === "en") assert.doesNotMatch(value, CJK, `en.${table}.${code} contains CJK`);
        if (locale === "ja" && CJK.test(text)) assert.match(value, KANA, `ja.${table}.${code} is not Japanese`);
      }
    }
    for (const [group, entries] of Object.entries(zh.messageKeys)) {
      for (const name of Object.keys(entries)) {
        const value = explainMessageKey(`${group}.${name}`);
        assert.ok(value);
        const localized = (errors.messageKeys as Record<string, Record<string, string>>)[group]?.[name];
        assert.ok(localized?.trim(), `${locale}.messageKeys.${group}.${name}`);
      }
    }
  }
});

test("lookupErrorText resolves each locale and never invents an explanation", () => {
  assert.equal(lookupErrorText("explanations", "DISK_LOW", "en"), MESSAGES.en.errors.explanations.DISK_LOW);
  assert.equal(lookupErrorText("bridge", "ASF_TIMEOUT", "ja"), MESSAGES.ja.errors.bridge.ASF_TIMEOUT);
  assert.notEqual(lookupErrorText("bridge", "ORB001", "en"), lookupErrorText("explanations", "ORB001", "en"));
  for (const locale of ["zh-CN", "en", "ja"] as const) {
    for (const code of ["UNKNOWN_CODE_X", "", "toString", "constructor", "__proto__"]) {
      assert.equal(lookupErrorText("explanations", code, locale), null, `${locale} ${code}`);
      assert.equal(lookupErrorText("bridge", code, locale), null, `${locale} ${code}`);
    }
    assert.equal(lookupErrorText("explanations", null, locale), null);
    assert.equal(lookupErrorText("explanations", 42, locale), null);
  }
  assert.equal(formatErrorWithCode("UNKNOWN_CODE_X"), "UNKNOWN_CODE_X");
  assert.equal(explainErrorCode("UNKNOWN_CODE_X"), null);
});

test("shell message_key maps to its zh-CN text; unknown keys stay unmapped", () => {
  assert.equal(explainMessageKey("application_service.unavailable"), fixture.bridge.V3_APPLICATION_UNAVAILABLE);
  assert.equal(explainMessageKey("application_service.invalid_request"), fixture.bridge.V3_APPLICATION_INVALID_REQUEST);
  assert.equal(explainMessageKey("application_service.gacos_task_failed"), fixture.bridge.GACOS_TASK_FAILED);
  assert.equal(explainMessageKey("shell.origin_not_allowed"), "当前页面来源未获准调用桌面功能，请重新打开 EOStage 窗口。");
  assert.equal(explainMessageKey("compat_worker.operation_failed"), "兼容组件操作失败，请重试；若持续出现，请修复或重新安装 EOStage 组件。");
  assert.equal(explainMessageKey("open_science.invalid_request"), zh.bridge.OPEN_SCIENCE_INVALID_REQUEST);
  assert.equal(explainMessageKey("open_science.unsupported_repository"), zh.bridge.OPEN_SCIENCE_UNSUPPORTED_REPO);
  assert.equal(explainMessageKey("open_science.blocked_url"), zh.bridge.OPEN_SCIENCE_BLOCKED_URL);
  assert.equal(explainMessageKey("open_science.upstream_error"), zh.bridge.OPEN_SCIENCE_UPSTREAM_ERROR);
  assert.equal(explainMessageKey("acp.node_runtime_missing"), zh.messageKeys.acp.node_runtime_missing);
  for (const key of ["fixture-sensitive", "disk_low", "shell.unknown", "shell.origin_not_allowed.extra", "toString.call", "", "ASF 认证不可用"]) {
    assert.equal(explainMessageKey(key), null, key);
  }
  assert.equal(explainMessageKey(undefined), null);
});

test("a projected message_key renders exactly like the raw key it replaces", () => {
  for (const [group, entries] of Object.entries(zh.messageKeys)) {
    for (const [name, text] of Object.entries(entries)) {
      for (const code of ["CATALOGUE_CAPABILITY_UNAVAILABLE", "NISAR_ARCHIVED_RECOVERY_SOURCE_INELIGIBLE", "UNKNOWN_CODE_X", "V3_APPLICATION_UNAVAILABLE"]) {
        assert.equal(
          formatBridgeErrorValue({ code, error: text }),
          formatBridgeErrorValue({ code, error: `${group}.${name}` }),
          `${code} with ${group}.${name}`,
        );
      }
    }
  }
});

test("zh-CN keeps the backend message_zh ahead of the code explanation", () => {
  assert.equal(preferCodeExplanation("后端原因", "DISK_LOW"), "后端原因");
  assert.equal(preferCodeExplanation("", "DISK_LOW"), fixture.explanations.DISK_LOW);
  assert.equal(preferCodeExplanation(undefined, "UNKNOWN_CODE_X"), null);
  assert.equal(formatBridgeErrorValue({ code: "ASF_TIMEOUT", error: "后端返回的中文说明" }), "后端返回的中文说明");
});
