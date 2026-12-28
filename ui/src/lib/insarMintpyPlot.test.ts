import test from "node:test";
import assert from "node:assert/strict";
import {
  CRAMERI_BASE_NAMES,
  CRAMERI_BASE_STOPS,
  CRAMERI_MULTI_SEQUENTIAL_BASES,
} from "./crameriColormaps.ts";
import {
  PINNED_SERIES_COLORS,
  ROMA_LEGEND_GRADIENT,
  VIK_R_LEGEND_GRADIENT,
  buildMintpyTimeSeriesGeometry,
  extractPairDatesFromFilename,
  formatPixelSeriesTsv,
  getVelocityColormapGradient,
  normalizeDateKey,
  normalizeVelocityColormap,
  selectTimeSeriesXAxisLabelIndexes,
} from "./insarMintpyPlot.ts";

test("normalizeDateKey handles ISO and compact MintPy dates", () => {
  assert.equal(normalizeDateKey("2026-09-25"), "20260925");
  assert.equal(normalizeDateKey("20260925"), "20260925");
  assert.equal(normalizeDateKey("2026-09-25T10:11:21Z"), "20260925");
});

test("buildMintpyTimeSeriesGeometry preserves right margin, weather risk flags, and unified pinned scale", () => {
  const geo = buildMintpyTimeSeriesGeometry(
    {
      dates: ["20260913", "20260925", "20261007", "20261031"],
      raw_mm: [0, 1.5, -5.2, -1.0],
      corrected_mm: [0, -11.6, -14.8, -15.4],
      fitted_mm: [-3.0, -7.8, -12.6, -17.4],
      residual_mm: [3.0, -3.8, -2.2, 2.0],
    },
    520,
    220,
    {
      flaggedDates: ["2026-09-25"],
      pinnedSeries: [
        {
          id: "100:200",
          label: "P1 (100, 200)",
          color: PINNED_SERIES_COLORS[0],
          row: 100,
          col: 200,
          dates: ["20260913", "20260925", "20261007", "20261031"],
          correctedMm: [0, 8.2, 18.4, 24.0],
        },
      ],
    }
  );

  assert.ok(geo !== null);
  assert.ok(geo.plotBox.x1 <= geo.width - 28, "Right plot margin leaves room for terminal date tick");
  assert.equal(geo.points[1].weatherRisk, true);
  assert.equal(geo.points[0].weatherRisk, false);
  assert.equal(geo.points[1].residualMm, -3.8);
  assert.ok(geo.yMaxMm >= 24.0, "Y domain expands to encompass pinned comparison series");
  assert.ok(geo.yMinMm <= -17.4);
  assert.equal(geo.pinnedPolylines.length, 1);
  assert.equal(geo.pinnedPolylines[0].points.length, 4);
  assert.equal(geo.pinnedPolylines[0].points[3].x, geo.points[3].x);
});

test("formatPixelSeriesTsv formats full metadata header and weather flag column", () => {
  const tsv = formatPixelSeriesTsv({
    row: 245,
    col: 663,
    lat: 32.65789,
    lon: 117.42143,
    dates: ["20260913", "20260925"],
    rawMm: [0, 1.5],
    correctedMm: [0, -11.6],
    fittedMm: [-3.0, -7.8],
    flaggedDates: ["2026-09-25"],
  });
  const lines = tsv.split("\n");
  assert.equal(lines.length, 4);
  assert.ok(lines[0].includes("32.65789"));
  assert.ok(lines[1].startsWith("date\traw_mm\tcorrected_mm"));
  assert.ok(lines[2].endsWith("\tnormal"));
  assert.ok(lines[3].endsWith("\thigh_rain_or_wind"));
});

test("extractPairDatesFromFilename parses HyP3 interferogram pair dates cleanly", () => {
  const parsed = extractPairDatesFromFilename("S1_303048_IW2_20260913_20260925_VV_INT80_A36F.zip");
  assert.deepEqual(parsed, {
    refDate: "2026-09-13",
    secDate: "2026-09-25",
    temporalDays: 12,
  });
  const gamma = extractPairDatesFromFilename(
    "S1AA_20250318T103610_20250517T103610_VVR060_INT40_G_weF_FB7D.zip"
  );
  assert.deepEqual(gamma, {
    refDate: "2025-03-18",
    secDate: "2025-05-17",
    temporalDays: 60,
  });
  assert.equal(extractPairDatesFromFilename("S1A_IW_SLC_single_20260913.zip"), null);
});


test("selectTimeSeriesXAxisLabelIndexes suppresses colliding final date ticks for 11 epochs", () => {
  const dates = [
    "20241030", "20241111", "20241123", "20241205", "20241217",
    "20250122", "20250203", "20250227", "20250311", "20250323", "20250404",
  ];
  const geo = buildMintpyTimeSeriesGeometry(
    {
      dates,
      raw_mm: dates.map((_, i) => -i * 10),
      corrected_mm: dates.map((_, i) => -i * 7),
      fitted_mm: dates.map((_, i) => -i * 7),
    },
    520,
    220
  );
  assert.ok(geo);
  const indexes = selectTimeSeriesXAxisLabelIndexes(geo.points);
  assert.equal(indexes[indexes.length - 1], 10, "final date label must be rendered");
  for (let k = 1; k < indexes.length; k += 1) {
    const gap = Math.abs(geo.points[indexes[k]].x - geo.points[indexes[k - 1]].x);
    assert.ok(gap >= 60, `x-axis labels ${indexes[k - 1]}->${indexes[k]} collide: gap=${gap}`);
  }
  assert.equal(indexes.includes(9), false, "penultimate 20250323 label must be suppressed next to 20250404");
  assert.deepEqual(indexes, [0, 3, 6, 10]);
});

test("normalizeVelocityColormap & getVelocityColormapGradient stay lockstepped with Crameri SSOT", () => {
  assert.equal(normalizeVelocityColormap(undefined), "roma");
  assert.equal(normalizeVelocityColormap("roma"), "roma");
  assert.equal(normalizeVelocityColormap("vik_r"), "vik_r");
  assert.equal(normalizeVelocityColormap("berlin_r"), "berlin_r");
  assert.equal(normalizeVelocityColormap("romao"), "romaO");
  assert.equal(normalizeVelocityColormap("batloww"), "batlowW");
  assert.equal(normalizeVelocityColormap("turbo_r"), "roma");
  assert.equal(normalizeVelocityColormap("jet_r"), "roma");
  assert.equal(normalizeVelocityColormap("rdbu_r"), "vik_r");
  assert.equal(normalizeVelocityColormap("rdbu"), "vik_r");

  const romaGrad = getVelocityColormapGradient("roma");
  assert.equal(romaGrad, ROMA_LEGEND_GRADIENT);
  assert.ok(romaGrad.includes("#7e1700 0%") && romaGrad.includes("#033198 100%"));
  assert.equal(romaGrad.includes("#a4fc3c"), false, "must not contain legacy turbo green midpoint");

  const vikRGrad = getVelocityColormapGradient("vik_r");
  assert.equal(vikRGrad, VIK_R_LEGEND_GRADIENT);
  // Exact linear-interpolation midpoint at u=0.5 matches Rust sample_lut_rgb parity.
  assert.ok(vikRGrad.includes("#590008 0%") && vikRGrad.includes("#ece6e1 50%") && vikRGrad.includes("#001261 100%"));
  assert.equal(getVelocityColormapGradient("rdbu_r"), VIK_R_LEGEND_GRADIENT);
});

function extractGradientColors(gradient: string): string[] {
  const match = gradient.match(/^linear-gradient\(90deg, (.+)\)$/);
  assert.ok(match, `Unexpected gradient format: ${gradient}`);
  return match[1].split(", ").map((stop) => stop.split(" ")[0]);
}

function extractGradientPositions(gradient: string): string[] {
  const match = gradient.match(/^linear-gradient\(90deg, (.+)\)$/);
  assert.ok(match, `Unexpected gradient format: ${gradient}`);
  return match[1].split(", ").map((stop) => stop.split(" ")[1]);
}

test("every accepted Crameri canonical and reversed (_r) colormap produces a distinct SSOT gradient with exact reversal symmetry", () => {
  assert.equal(CRAMERI_BASE_NAMES.length, 19);
  const seenGradients = new Set<string>();

  for (const base of CRAMERI_BASE_NAMES) {
    const revId = `${base}_r`;
    assert.equal(normalizeVelocityColormap(base), base);
    assert.equal(normalizeVelocityColormap(base.toLowerCase()), base);
    assert.equal(normalizeVelocityColormap(revId), revId);
    assert.equal(normalizeVelocityColormap(revId.toLowerCase()), revId);

    const fwdGrad = getVelocityColormapGradient(base);
    const revGrad = getVelocityColormapGradient(revId);

    assert.ok(!seenGradients.has(fwdGrad), `Duplicate gradient for canonical colormap ${base}`);
    seenGradients.add(fwdGrad);
    assert.ok(!seenGradients.has(revGrad), `Duplicate gradient for reversed colormap ${revId}`);
    seenGradients.add(revGrad);

    if (base !== "roma") {
      assert.notEqual(fwdGrad, ROMA_LEGEND_GRADIENT, `${base} must not silently fall back to roma`);
    }
    assert.notEqual(revGrad, ROMA_LEGEND_GRADIENT, `${revId} must not silently fall back to roma`);

    const fwdColors = extractGradientColors(fwdGrad);
    const revColors = extractGradientColors(revGrad);
    const fwdPos = extractGradientPositions(fwdGrad);
    const revPos = extractGradientPositions(revGrad);

    const expectedLen = CRAMERI_MULTI_SEQUENTIAL_BASES.has(base) ? 18 : 17;
    assert.equal(fwdColors.length, expectedLen, `${base} stop count`);
    assert.deepEqual(fwdColors, [...CRAMERI_BASE_STOPS[base]]);
    assert.deepEqual(revColors, [...fwdColors].reverse(), `${revId} must reverse ${base} stops exactly`);
    assert.deepEqual(revPos, fwdPos, `${revId} must preserve symmetric stop positions`);

    if (CRAMERI_MULTI_SEQUENTIAL_BASES.has(base)) {
      assert.ok(fwdPos.includes("49.8%") && fwdPos.includes("50.2%"), `${base} must preserve sharp sea-level boundary`);
    }
  }

  assert.equal(seenGradients.size, CRAMERI_BASE_NAMES.length * 2);

  // Explicit polarity check for roma vs roma_r (opposite red/blue ends).
  const romaFwd = extractGradientColors(getVelocityColormapGradient("roma"));
  const romaRev = extractGradientColors(getVelocityColormapGradient("roma_r"));
  assert.equal(romaFwd[0], "#7e1700");
  assert.equal(romaFwd[romaFwd.length - 1], "#033198");
  assert.equal(romaRev[0], "#033198");
  assert.equal(romaRev[romaRev.length - 1], "#7e1700");
});
