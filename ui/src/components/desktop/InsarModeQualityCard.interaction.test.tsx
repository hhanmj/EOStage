import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { fireEvent, render } from "@/test-utils/render-harness";
import type { InsarModeQualityVerdict } from "@/shell/api/insarMintpy";
import { InsarModeQualityCard, localizeInsarModeQualityReason } from "./InsarModeQualityCard";

const RISK_VERDICT: InsarModeQualityVerdict = {
  contract_version: 2,
  schema_version: 2,
  base_mode: "no",
  corrected_mode: "height_correlation",
  mode: "height_correlation",
  comparison_scope: "no_vs_corrected_mintpy_products",
  status: "RISK",
  verdict_id: "a".repeat(64),
  provenance: {
    base_mode: "no",
    corrected_mode: "height_correlation",
    base_observed_modes: ["no"],
    corrected_observed_modes: ["height_correlation"],
    corrected_inputs_distinct: true,
    signal_mask: "/tmp/fault.h5",
    base_timeseries_mode: "no",
    base_velocity_mode: "no",
    corrected_timeseries_mode: "height_correlation",
    corrected_velocity_mode: "height_correlation",
  },
  reasons: [
    {
      code: "STABLE_RMS_MEDIAN_WORSE",
      severity: "RISK",
      message: "稳定区域 RMS 中位数恶化超过 10%（1.173 倍）。",
      ratio: 1.1725,
    },
    {
      code: "DEM_CORRELATION_INCREASE",
      severity: "RISK",
      message: "DEM 绝对相关显著升高。",
      magnitude_delta: 0.586,
      corrected_abs: 0.6083,
    },
  ],
  metrics: {
    stable_rms: {
      pixel_count: 431,
      no_median_mm: 2.8022,
      corrected_median_mm: 3.2858,
      no_p95_mm: 11.4185,
      corrected_p95_mm: 21.5601,
      median_ratio: 1.1725,
      p95_ratio: 1.888,
    },
    dem_correlation: { no: 0.022, corrected: 0.6083, signed_delta: 0.5863, magnitude_delta: 0.5863, absolute_change: 0.5863 },
    valid_pixels: { no: 84399, corrected: 84399, retention_ratio: 1.0 },
    high_signal_retention: {
      verification_status: "VERIFIED",
      method: "provided_fault_or_high_signal_mask",
      paired_pixel_count: 84399,
      pixel_count: 1447,
      retention_ratio: 1.1555,
      field_correlation: 0.976,
    },
  },
  thresholds: {},
  inputs: {},
};

test("step 05 quality card shows risk metrics and expands the same structured reasons", () => {
  const view = render(React.createElement(InsarModeQualityCard, { verdict: RISK_VERDICT }));
  try {
    const card = view.getByTestId("insar-mode-quality-card");
    assert.equal(card.getAttribute("data-status"), "RISK");
    assert.match(view.getByTestId("insar-mode-quality-badge").textContent ?? "", /RISK/);
    assert.match(card.textContent ?? "", /2\.80 → 3\.29 mm/);
    assert.match(card.textContent ?? "", /0\.022 → 0\.608/);
    assert.match(card.textContent ?? "", /115\.5%/);
    assert.match(card.textContent ?? "", /处理成功不代表改正质量更优/);
    assert.equal(view.queryByTestId("insar-mode-quality-reasons"), null);

    const toggle = view.getByTestId("insar-mode-quality-reasons-toggle");
    assert.equal(toggle.getAttribute("aria-expanded"), "false");
    fireEvent.click(toggle);
    assert.equal(toggle.getAttribute("aria-expanded"), "true");
    const reasons = view.getByTestId("insar-mode-quality-reasons");
    assert.match(reasons.textContent ?? "", /STABLE_RMS|RMS/);
    assert.match(reasons.textContent ?? "", /DEM 绝对相关/);

    fireEvent.click(toggle);
    assert.equal(view.queryByTestId("insar-mode-quality-reasons"), null);
  } finally {
    view.unmount();
  }
});

test("quality reasons are localized in English and Japanese", () => {
    const reason = RISK_VERDICT.reasons[1];
    const en = localizeInsarModeQualityReason(reason, "en");
    const ja = localizeInsarModeQualityReason(reason, "ja");
    assert.match(en, /Absolute DEM correlation increased/);
    assert.match(ja, /DEM 絶対相関/);
    assert.doesNotMatch(en, /[\u4e00-\u9fff]/);
    assert.doesNotMatch(ja, /显著|产物|相关|质量/);
});

test("quality card localizes every non-verified signal state instead of an em dash", () => {
  for (const verification_status of ["UNVERIFIED", "INSUFFICIENT_PAIRED_SAMPLE", "INSUFFICIENT_MASK_SAMPLE", "INCOMPLETE"]) {
    const view = render(React.createElement(InsarModeQualityCard, {
      verdict: {
        ...RISK_VERDICT,
        metrics: {
          ...RISK_VERDICT.metrics,
          high_signal_retention: {
            ...RISK_VERDICT.metrics.high_signal_retention,
            verification_status,
            retention_ratio: null,
          },
        },
      },
    }));
    try {
      assert.match(view.getByTestId("insar-mode-quality-card").textContent ?? "", /未验证/);
      assert.doesNotMatch(view.getByTestId("insar-mode-quality-card").textContent ?? "", /—/);
    } finally {
      view.unmount();
    }
  }
});

test("quality card preserves PASS and FAIL semantics and hides when not evaluated", () => {
  const pass = render(React.createElement(InsarModeQualityCard, {
    verdict: { ...RISK_VERDICT, status: "PASS", reasons: [] },
  }));
  try {
    assert.equal(pass.getByTestId("insar-mode-quality-card").getAttribute("data-status"), "PASS");
    assert.equal(pass.queryByTestId("insar-mode-quality-reasons-toggle"), null);
  } finally {
    pass.unmount();
  }

  const fail = render(React.createElement(InsarModeQualityCard, {
    verdict: {
      ...RISK_VERDICT,
      status: "FAIL",
      reasons: [{ code: "VALID_PIXEL_SIGNAL_SEVERE_CHANGE", severity: "FAIL", message: "信号严重丢失。" }],
      metrics: { ...RISK_VERDICT.metrics, valid_pixels: { no: 1000, corrected: 100, retention_ratio: 0.1 } },
    },
  }));
  try {
    assert.equal(fail.getByTestId("insar-mode-quality-card").getAttribute("data-status"), "FAIL");
    assert.match(fail.getByTestId("insar-mode-quality-card").textContent ?? "", /1,000 → 100 \(10\.0%\)/);
  } finally {
    fail.unmount();
  }

  const empty = render(React.createElement(InsarModeQualityCard, { verdict: null }));
  try {
    assert.equal(empty.queryByTestId("insar-mode-quality-card"), null);
  } finally {
    empty.unmount();
  }
});

test("flat quality card renders single-row spatial and stable RMS without border box and folds notice into reasons", () => {
  const view = render(
    React.createElement(InsarModeQualityCard, {
      verdict: RISK_VERDICT,
      variant: "flat",
      spatialRms: { before: 41.16, after: 30.93 },
    }),
  );
  try {
    const card = view.getByTestId("insar-mode-quality-card");
    assert.equal(card.className.includes("border-sp-line"), false);
    assert.ok(view.getByTestId("insar-step04-spatial-rms").textContent?.includes("41.16 → 30.93 mm"));
    assert.ok(view.getByTestId("insar-step04-stable-rms").textContent?.includes("2.80 → 3.29 mm"));
    // Notice is folded into the expanded reasons panel when collapsed.
    assert.equal(card.textContent?.includes("处理成功不代表改正质量更优"), false);
    fireEvent.click(view.getByTestId("insar-mode-quality-reasons-toggle"));
    assert.ok(view.getByTestId("insar-mode-quality-reasons").textContent?.includes("处理成功不代表改正质量更优"));
  } finally {
    view.unmount();
  }
});

test("compact flat quality card hides metrics list by default and still expands reasons on click", () => {
  const view = render(
    React.createElement(InsarModeQualityCard, {
      verdict: RISK_VERDICT,
      variant: "flat",
      compact: true,
    }),
  );
  try {
    assert.ok(view.getByTestId("insar-mode-quality-badge"));
    const toggle = view.getByTestId("insar-mode-quality-reasons-toggle");
    assert.equal(view.queryByTestId("insar-step04-stable-rms"), null);
    assert.equal(view.queryByTestId("insar-mode-quality-reasons"), null);
    fireEvent.click(toggle);
    assert.equal(toggle.getAttribute("aria-expanded"), "true");
    assert.ok(view.getByTestId("insar-mode-quality-reasons").textContent?.includes("DEM 绝对相关"));
  } finally {
    view.unmount();
  }
});

test("flat unverified-ROI card renders only one Info icon on the badge and none beside mode transition", () => {
  const unverified: InsarModeQualityVerdict = {
    ...RISK_VERDICT,
    status: "RISK",
    reasons: [
      {
        code: "SIGNAL_RETENTION_UNVERIFIED",
        severity: "RISK",
        message: "No external ROI mask provided.",
      },
    ],
    metrics: {
      ...RISK_VERDICT.metrics,
      valid_pixels: { no: 1000, corrected: 960, retention_ratio: 0.96 },
      stable_rms: {
        ...RISK_VERDICT.metrics.stable_rms!,
        median_ratio: 0.98,
        p95_ratio: 1.02,
      },
    },
  };
  const view = render(
    React.createElement(InsarModeQualityCard, { verdict: unverified, variant: "flat" }),
  );
  try {
    const badge = view.getByTestId("insar-mode-quality-badge");
    assert.ok(badge.textContent?.includes("已通过 · 未提供外部ROI校验"));
    assert.equal(badge.querySelectorAll("svg").length, 1);
    const transitionEl = Array.from(view.getByTestId("insar-mode-quality-card").querySelectorAll("span"))
      .find((el) => el.textContent === "no → height_correlation");
    assert.ok(transitionEl);
    assert.equal(transitionEl.previousElementSibling, badge);
  } finally {
    view.unmount();
  }
});
