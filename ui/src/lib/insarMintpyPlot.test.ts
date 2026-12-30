import test from "node:test";
import assert from "node:assert/strict";
import {
  CRAMERI_BASE_NAMES,
  CRAMERI_BASE_STOPS,
  CRAMERI_CATEGORY_ORDER,
  CRAMERI_MULTI_SEQUENTIAL_BASES,
  CRAMERI_PRESETS,
  CRAMERI_PRESET_GROUPS,
  isCrameriZeroAnchored,
} from "./crameriColormaps.ts";
import {
  PINNED_SERIES_COLORS,
  ROMA_LEGEND_GRADIENT,
  VIK_R_LEGEND_GRADIENT,
  buildMintpyTimeSeriesGeometry,
  computeAsymmetricZeroPct,
  computeNiceTimeSeriesTicks,
  extractPairDatesFromFilename,
  formatNiceTickLabel,
  formatPixelSeriesTsv,
  getColormapPolarityInfo,
  getVelocityColormapGradient,
  isValidAsymmetricRange,
  normalizeDateKey,
  normalizeVelocityColormap,
  selectTimeSeriesXAxisLabelIndexes,
  toggleVelocityColormapReverse,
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

test("all 4 Crameri v8.0.1 groups expose the exact 19 canonical presets and dark-mode metadata", () => {
  assert.deepEqual([...CRAMERI_CATEGORY_ORDER], [
    "diverging",
    "sequential",
    "cyclic",
    "multi_sequential",
  ]);
  assert.equal(CRAMERI_PRESETS.length, 19);
  assert.deepEqual(
    CRAMERI_PRESET_GROUPS.diverging.map((p) => p.id),
    ["roma", "vik_r", "berlin_r", "broc_r", "cork_r", "bam"],
  );
  assert.deepEqual(
    CRAMERI_PRESET_GROUPS.sequential.map((p) => p.id),
    ["batlow", "batlowW", "lajolla", "bilbao", "oslo", "lipari", "glasgow"],
  );
  assert.deepEqual(
    CRAMERI_PRESET_GROUPS.cyclic.map((p) => p.id),
    ["romaO", "bamO", "brocO"],
  );
  assert.deepEqual(
    CRAMERI_PRESET_GROUPS.multi_sequential.map((p) => p.id),
    ["oleron", "bukavu", "fes"],
  );

  assert.equal(getColormapPolarityInfo("berlin_r").recommendedDarkMode, true);
  assert.equal(getColormapPolarityInfo("oslo").recommendedDarkMode, true);
  assert.equal(getColormapPolarityInfo("roma").recommendedDarkMode, false);
  assert.equal(isCrameriZeroAnchored("roma"), true);
  assert.equal(isCrameriZeroAnchored("oleron"), true);
  assert.equal(isCrameriZeroAnchored("batlow"), false);
  assert.equal(isCrameriZeroAnchored("romaO"), false);
});

test("toggleVelocityColormapReverse & polarity metadata stay symmetric for _r", () => {
  assert.equal(toggleVelocityColormapReverse("roma"), "roma_r");
  assert.equal(toggleVelocityColormapReverse("roma_r"), "roma");
  assert.equal(toggleVelocityColormapReverse("vik_r"), "vik");
  assert.equal(toggleVelocityColormapReverse("vik"), "vik_r");
  assert.equal(toggleVelocityColormapReverse("turbo_r"), "roma_r");
  assert.equal(toggleVelocityColormapReverse("rdbu_r"), "vik");

  const romaPol = getColormapPolarityInfo("roma");
  const romaRPol = getColormapPolarityInfo("roma_r");
  assert.equal(romaPol.negativeColorKey, "red");
  assert.equal(romaPol.positiveColorKey, "blue");
  assert.equal(romaRPol.negativeColorKey, "blue");
  assert.equal(romaRPol.positiveColorKey, "red");

  const bamPol = getColormapPolarityInfo("bam");
  const bamRPol = getColormapPolarityInfo("bam_r");
  assert.equal(bamPol.negativeColorKey, "magenta");
  assert.equal(bamPol.positiveColorKey, "green");
  assert.equal(bamRPol.negativeColorKey, "green");
  assert.equal(bamRPol.positiveColorKey, "magenta");
});

test("asymmetric zero-anchored gradient anchors 0 at exact zeroPct with zero dead-zone plateau", () => {
  assert.equal(computeAsymmetricZeroPct(-80, 20), 80);
  assert.equal(computeAsymmetricZeroPct(-50, 50), 50);
  assert.equal(computeAsymmetricZeroPct(-120, 30), 80);
  // Same-sign or invalid ranges return null (no NaN / Infinity).
  assert.equal(computeAsymmetricZeroPct(10, 50), null);
  assert.equal(computeAsymmetricZeroPct(-50, -10), null);
  assert.equal(computeAsymmetricZeroPct(20, 10), null);
  assert.equal(computeAsymmetricZeroPct(10, 10), null);
  assert.equal(computeAsymmetricZeroPct(Number.NaN, 10), null);
  assert.equal(isValidAsymmetricRange(20, 10), false);
  assert.equal(isValidAsymmetricRange(10, 10), false);
  assert.equal(isValidAsymmetricRange(-80, 20), true);

  // Symmetric asymmetric spec matches default roma gradient identically.
  assert.equal(
    getVelocityColormapGradient("roma", { mode: "asymmetric", vmin: -50, vmax: 50 }),
    ROMA_LEGEND_GRADIENT,
  );

  // Asymmetric [-80, +20] pins neutral midpoint (index 8 of 17 = #c1eac3) at exactly 80%!
  const asymGrad = getVelocityColormapGradient("roma", {
    mode: "asymmetric",
    vmin: -80,
    vmax: 20,
  });
  const asymPositions = extractGradientPositions(asymGrad);
  const asymColors = extractGradientColors(asymGrad);
  assert.equal(asymColors[0], "#7e1700");
  assert.equal(asymPositions[0], "0%");
  assert.equal(asymColors[8], "#c1eac3");
  assert.equal(asymPositions[8], "80%");
  assert.equal(asymColors[16], "#033198");
  assert.equal(asymPositions[16], "100%");
  // Strictly increasing positions — zero dead-zone plateau.
  const numericPos = asymPositions.map((p) => Number.parseFloat(p));
  for (let i = 1; i < numericPos.length; i += 1) {
    assert.ok(numericPos[i] > numericPos[i - 1], `Stop ${i} must strictly increase`);
  }
  assert.ok(!asymGrad.includes("NaN") && !asymGrad.includes("Infinity"));

  // Multi-sequential oleron preserves sharp sea-level jump straddling zeroPct=80%.
  const oleronAsym = getVelocityColormapGradient("oleron", {
    mode: "asymmetric",
    vmin: -80,
    vmax: 20,
  });
  const oleronPos = extractGradientPositions(oleronAsym).map((p) => Number.parseFloat(p));
  assert.ok(oleronPos[8] < 80 && oleronPos[8] > 79.5, `ocean edge ${oleronPos[8]}`);
  assert.ok(oleronPos[9] > 80 && oleronPos[9] < 80.5, `land edge ${oleronPos[9]}`);

  // Invalid vmin >= vmax falls back cleanly to standard gradient.
  assert.equal(
    getVelocityColormapGradient("vik_r", { mode: "asymmetric", vmin: 25, vmax: 10 }),
    VIK_R_LEGEND_GRADIENT,
  );
  // Sequential colormap ignores zeroPct pivot.
  assert.equal(
    getVelocityColormapGradient("batlow", { mode: "asymmetric", vmin: -80, vmax: 20 }),
    getVelocityColormapGradient("batlow"),
  );
});

test("computeNiceTimeSeriesTicks produces rounded ticks and always includes exact 0 across zero-spanning ranges", () => {
  const res = computeNiceTimeSeriesTicks(-144.42, 12.7, 5);
  assert.ok(res.ticks.includes(0), `Expected 0 tick in ${JSON.stringify(res.ticks)}`);
  assert.ok(res.min <= -144.42 && res.max >= 12.7);
  for (const tick of res.ticks) {
    assert.equal(formatNiceTickLabel(tick, res.step), String(Math.round(tick)));
  }

  // Low-amplitude sub-0.5 mm series must keep strictly distinct tick labels (no duplicate 0.0/0.3).
  const tinyAxis = computeNiceTimeSeriesTicks(-0.45, 0.35, 5);
  const tinyLabels = tinyAxis.ticks.map((t) => formatNiceTickLabel(t, tinyAxis.step));
  assert.ok(tinyLabels.includes("0"), `Expected 0 in tiny labels: ${JSON.stringify(tinyLabels)}`);
  assert.equal(
    new Set(tinyLabels).size,
    tinyLabels.length,
    `Duplicate tick labels found for sub-0.5mm range: ${JSON.stringify(tinyLabels)}`,
  );

  const geo = buildMintpyTimeSeriesGeometry({
    dates: ["20241001", "20241101", "20241201"],
    raw_mm: [4.2, -31.8, -68.9],
    corrected_mm: [3.1, -30.4, -67.2],
    fitted_mm: [0, -33.5, -67.0],
  });
  assert.ok(geo !== null);
  assert.ok(
    geo.yTicks.some((t) => t.label === "0"),
    `Expected exact 0 tick label in ${JSON.stringify(geo.yTicks.map((t) => t.label))}`,
  );
});
