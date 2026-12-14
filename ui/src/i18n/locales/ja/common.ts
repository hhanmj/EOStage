import type { Messages } from "../../types.ts";

export const common: Messages["common"] = {
  locale: {
    "zh-CN": "简体中文",
    en: "English",
    ja: "日本語",
  },
  sample: {
    greeting: "こんにちは、{name}さん",
    count_other: "{count} 件",
  },
  validation: {
    pathRangeOrder: "Path の開始値は終了値以下にしてください",
    frameRangeOrder: "フレームの開始値は終了値以下にしてください",
  },
};
