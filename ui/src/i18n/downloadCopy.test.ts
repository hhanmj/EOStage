import assert from "node:assert/strict";
import test from "node:test";
import {
  normalizeTaskDisplayName,
  normalizeTaskProviderLabel,
} from "../components/desktop/downloadFilterLogic.ts";
import { formatTaskEta } from "../lib/loadingStateMachine.ts";
import { CLEAR_HISTORY_DIALOG_TEXT, RETRY_FALLBACK_DIALOG_TEXT } from "../shell/api/taskLogic.ts";
import { getCurrentLocale, setCurrentLocale } from "./index.ts";

test("download labels, ETA and confirmations follow locale changes after import", () => {
  const initial = getCurrentLocale();
  try {
    for (const [locale, retry, clear, unnamed, duration] of [
      ["en", "Search again and retry", "Clear history", "Untitled task", "About 1h 2m left"],
      ["ja", "再検索して再試行", "履歴を消去", "無題のタスク", "残り約1時間2分"],
    ] as const) {
      setCurrentLocale(locale);
      assert.equal(RETRY_FALLBACK_DIALOG_TEXT.title, retry);
      assert.equal(CLEAR_HISTORY_DIALOG_TEXT.title, clear);
      assert.equal(normalizeTaskDisplayName(null), unnamed);
      assert.equal(formatTaskEta({ kind: "eta", secondsLeft: 3720, textZh: "" }), duration);
      const labels = [
        ...Object.values(RETRY_FALLBACK_DIALOG_TEXT),
        ...Object.values(CLEAR_HISTORY_DIALOG_TEXT),
        normalizeTaskProviderLabel("compat.optical"),
        normalizeTaskProviderLabel("GACOS"),
        normalizeTaskDisplayName({ dataset: "FABDEM" }),
        normalizeTaskDisplayName({ category: "dem_convert" }),
      ].join(" ");
      assert.doesNotMatch(labels, locale === "en" ? /[一-龥]/ : /光学卫星|官方申请|去林冠|高程|清除历史|重新搜索/);
    }
  } finally {
    setCurrentLocale(initial);
  }
});
