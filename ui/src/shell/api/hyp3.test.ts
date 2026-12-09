import assert from "node:assert/strict";
import test from "node:test";
import type { SceneRow } from "../../lib/bridge.ts";
import {
  buildMultiBurstPairs,
  buildSbasThresholdPairs,
  buildSequentialPairs,
  buildSingleReferencePairs,
  computeExpirationBadge,
  estimateBatchCredits,
  estimateJobCredits,
  extractHyp3CandidateFromScene,
  extractHyp3ErrorMessage,
  extractInsarErrorCode,
  summarizeHyp3CandidatesAndGroups,
  type Hyp3CostTable,
} from "./hyp3.ts";

function makeScene(overrides: Partial<SceneRow>): SceneRow {
  return {
    scene_id: "ASF::SENTINEL-1::placeholder",
    platform: "SENTINEL-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: "2025-01-01T10:00:00Z",
    absolute_orbit: 50000,
    relative_orbit: 42,
    path: 42,
    frame: 120,
    orbit_direction: "ASCENDING",
    has_url: true,
    ...overrides,
  };
}

test("extracts S1A/B/C/D raw granules from native_metadata even when scene_id is product_key", () => {
  const s1c = makeScene({
    product_key: "ASF::SENTINEL-1::S1C_IW_SLC__1SDV_20250101T100000_20250101T100025_001000_002000_ABCD-SLC",
    scene_id: "ASF::SENTINEL-1::S1C_IW_SLC__1SDV_20250101T100000_20250101T100025_001000_002000_ABCD-SLC",
    product_id: "ASF::SENTINEL-1::S1C_IW_SLC__1SDV_20250101T100000_20250101T100025_001000_002000_ABCD-SLC",
    file_name: "S1C_IW_SLC__1SDV_20250101T100000_20250101T100025_001000_002000_ABCD.zip",
    processing_level: "SLC",
    native_metadata: {
      scene_id: "S1C_IW_SLC__1SDV_20250101T100000_20250101T100025_001000_002000_ABCD-SLC",
    },
  });
  const c1 = extractHyp3CandidateFromScene(s1c);
  assert.ok(c1);
  assert.equal(c1.kind, "slc");
  assert.equal(c1.granuleId, "S1C_IW_SLC__1SDV_20250101T100000_20250101T100025_001000_002000_ABCD");

  const s1d = makeScene({
    scene_id: "ASF::SENTINEL-1::S1D_IW_GRDH_1SDV_20260101T100000_20260101T100025_001000_002000_EF12-GRD_HD",
    product_type: "GRD",
    processing_level: "GRD_HD",
    native_metadata: {
      properties: {
        sceneName: "S1D_IW_GRDH_1SDV_20260101T100000_20260101T100025_001000_002000_EF12-GRD_HD",
      },
    },
  });
  const c2 = extractHyp3CandidateFromScene(s1d);
  assert.ok(c2);
  assert.equal(c2.kind, "grd");
  assert.equal(c2.granuleId, "S1D_IW_GRDH_1SDV_20260101T100000_20260101T100025_001000_002000_EF12");
});

test("extracts burst candidates with regex fallback so distinct burst IDs never collide", () => {
  const b1 = makeScene({
    product_key: "ASF::SLC-BURST::S1_136231_IW2_20250101T022312_VV_7C85-BURST",
    scene_id: "ASF::SLC-BURST::S1_136231_IW2_20250101T022312_VV_7C85-BURST",
    processing_level: "BURST",
    acquisition_datetime: "2025-01-01T02:23:12Z",
    polarization: "",
  });
  const b2 = makeScene({
    product_key: "ASF::SLC-BURST::S1_136231_IW2_20250113T022312_VV_9912-BURST",
    scene_id: "ASF::SLC-BURST::S1_136231_IW2_20250113T022312_VV_9912-BURST",
    processing_level: "BURST",
    acquisition_datetime: "2025-01-13T02:23:12Z",
    polarization: "",
  });
  const bOther = makeScene({
    product_key: "ASF::SLC-BURST::S1_999888_IW1_20250125T022312_VV_AA11-BURST",
    scene_id: "ASF::SLC-BURST::S1_999888_IW1_20250125T022312_VV_AA11-BURST",
    processing_level: "BURST",
    acquisition_datetime: "2025-01-25T02:23:12Z",
    polarization: "",
  });

  const c1 = extractHyp3CandidateFromScene(b1)!;
  const c2 = extractHyp3CandidateFromScene(b2)!;
  const cOther = extractHyp3CandidateFromScene(bOther)!;

  assert.equal(c1.kind, "burst");
  assert.equal(c1.burstRelativeId, 136231);
  assert.equal(c1.burstSubswath, "IW2");
  assert.equal(c1.polarization, "VV");
  assert.equal(c1.groupKey, c2.groupKey);
  assert.notEqual(c1.groupKey, cOther.groupKey);

  const seqPairs = buildSequentialPairs([c1, c2, cOther]);
  assert.equal(seqPairs.length, 1);
  assert.equal(seqPairs[0].reference.granuleId, "S1_136231_IW2_20250101T022312_VV_7C85-BURST");
  assert.equal(seqPairs[0].secondary.granuleId, "S1_136231_IW2_20250113T022312_VV_9912-BURST");
  assert.equal(seqPairs[0].temporalDays, 12);
});

test("filters sequential, single-ref and multi-burst pairs by maxTemporalBaselineDays and reports exclusions", () => {
  const scenes: SceneRow[] = [
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20250101T100000_20250101T100025_001000_002000_AAA1",
      acquisition_datetime: "2025-01-01T10:00:00Z",
      processing_level: "SLC",
      relative_orbit: 42,
      frame: 100,
    }),
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20250113T100000_20250113T100025_001001_002001_AAA2",
      acquisition_datetime: "2025-01-13T10:00:00Z",
      processing_level: "SLC",
      relative_orbit: 42,
      frame: 100,
    }),
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20251001T100000_20251001T100025_001002_002002_AAA3",
      acquisition_datetime: "2025-10-01T10:00:00Z",
      processing_level: "SLC",
      relative_orbit: 42,
      frame: 100,
    }),
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20250201T100000_20250201T100025_001003_002003_BBB1",
      acquisition_datetime: "2025-02-01T10:00:00Z",
      processing_level: "SLC",
      relative_orbit: 99,
      frame: 100,
    }),
    makeScene({
      scene_id: "S1A_IW_GRDH_1SDV_20250105T100000_20250105T100025_001004_002004_CCC1",
      acquisition_datetime: "2025-01-05T10:00:00Z",
      product_type: "GRD",
      processing_level: "GRD_HD",
      relative_orbit: 42,
      frame: 100,
    }),
  ];

  const report = summarizeHyp3CandidatesAndGroups(scenes, "INSAR_GAMMA");
  assert.equal(report.eligible.length, 5);
  assert.equal(report.groups.length, 2);
  const reasons = report.exclusions.map((e) => e.reason).sort();
  assert.deepEqual(reasons, ["incompatible_product_type", "single_scene"]);

  const slcs = report.eligible.filter((c) => c.kind === "slc");
  assert.equal(buildSequentialPairs(slcs, { maxNeighbors: 1, maxTemporalBaselineDays: null }).length, 2);
  assert.equal(buildSequentialPairs(slcs, { maxNeighbors: 1, maxTemporalBaselineDays: 200 }).length, 1);
  assert.equal(
    buildSingleReferencePairs(slcs, slcs[0].granuleId, { maxTemporalBaselineDays: 200 }).length,
    1
  );

  const mb1 = extractHyp3CandidateFromScene(
    makeScene({
      scene_id: "S1_136231_IW2_20250101T022312_VV_7C85-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2025-01-01T02:23:12Z",
      native_metadata: { burst: { full_burst_id: "042_136231_IW2", subswath: "IW2", burst_index: 1 } },
    })
  )!;
  const mb2 = extractHyp3CandidateFromScene(
    makeScene({
      scene_id: "S1_136232_IW2_20250101T022315_VV_7C85-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2025-01-01T02:23:15Z",
      native_metadata: { burst: { full_burst_id: "042_136232_IW2", subswath: "IW2", burst_index: 2 } },
    })
  )!;
  const mb3 = extractHyp3CandidateFromScene(
    makeScene({
      scene_id: "S1_136231_IW2_20251101T022312_VV_8D11-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2025-11-01T02:23:12Z",
      native_metadata: { burst: { full_burst_id: "042_136231_IW2", subswath: "IW2", burst_index: 1 } },
    })
  )!;
  const mb4 = extractHyp3CandidateFromScene(
    makeScene({
      scene_id: "S1_136232_IW2_20251101T022315_VV_8D11-BURST",
      processing_level: "BURST",
      acquisition_datetime: "2025-11-01T02:23:15Z",
      native_metadata: { burst: { full_burst_id: "042_136232_IW2", subswath: "IW2", burst_index: 2 } },
    })
  )!;

  assert.equal(
    buildMultiBurstPairs([mb1, mb2, mb3, mb4], { pairingMode: "sequential", maxTemporalBaselineDays: null }).length,
    1
  );
  assert.equal(
    buildMultiBurstPairs([mb1, mb2, mb3, mb4], { pairingMode: "sequential", maxTemporalBaselineDays: 200 }).length,
    0
  );
});

test("estimates batch credits dynamically from cost table and computes expiration badges", () => {
  const customTable: Hyp3CostTable = {
    rtc_gamma_by_resolution: { "30": 7, "20": 20, "10": 80 },
    insar_gamma_by_looks: { "20x4": 12, "10x2": 19 },
    insar_isce_burst_cost: 2,
    insar_isce_multi_burst_by_looks: {
      "20x4": { "2": 3 },
    },
  };
  assert.equal(
    estimateJobCredits(
      {
        job_type: "INSAR_GAMMA",
        job_parameters: {
          granules: ["a", "b"],
          looks: "10x2",
          phase_filter_parameter: 0.6,
          include_dem: true,
          include_inc_map: true,
          include_look_vectors: true,
          include_los_displacement: false,
          include_displacement_maps: false,
          include_wrapped_phase: false,
          apply_water_mask: false,
        },
      },
      customTable
    ),
    19
  );
  assert.equal(
    estimateBatchCredits(
      [
        {
          job_type: "INSAR_ISCE_BURST",
          job_parameters: { granules: ["a", "b"], looks: "20x4", apply_water_mask: false },
        },
        {
          job_type: "INSAR_ISCE_MULTI_BURST",
          job_parameters: { reference: ["a", "b"], secondary: ["c", "d"], looks: "20x4", apply_water_mask: false },
        },
      ],
      customTable
    ),
    5
  );

  const now = Date.parse("2026-11-22T00:00:00Z");
  assert.deepEqual(computeExpirationBadge("2026-11-21T23:59:59Z", now), { status: "expired", remainingDays: 0 });
  assert.deepEqual(computeExpirationBadge("2026-11-24T00:00:00Z", now), { status: "expiring_soon", remainingDays: 2 });
  assert.deepEqual(computeExpirationBadge("2026-12-06T00:00:00Z", now), { status: "active", remainingDays: 14 });
  assert.deepEqual(computeExpirationBadge(null, now), { status: "unknown", remainingDays: null });
});

test("buildSbasThresholdPairs filters monotonically by Δt and |ΔB⊥| while passing through unknown Bperp", () => {
  const cands = [
    extractHyp3CandidateFromScene(
      makeScene({
        scene_id: "S1_084467_IW2_20260901T100450_VV_A001-BURST",
        processing_level: "BURST",
        acquisition_datetime: "2026-09-01T10:04:50Z",
      })
    )!,
    extractHyp3CandidateFromScene(
      makeScene({
        scene_id: "S1_084467_IW2_20260913T100450_VV_A002-BURST",
        processing_level: "BURST",
        acquisition_datetime: "2026-09-13T10:04:50Z",
      })
    )!,
    extractHyp3CandidateFromScene(
      makeScene({
        scene_id: "S1_084467_IW2_20260925T100450_VV_A003-BURST",
        processing_level: "BURST",
        acquisition_datetime: "2026-09-25T10:04:50Z",
      })
    )!,
    extractHyp3CandidateFromScene(
      makeScene({
        scene_id: "S1_084467_IW2_20261112T100450_VV_A004-BURST",
        processing_level: "BURST",
        acquisition_datetime: "2026-11-12T10:04:50Z",
      })
    )!,
  ];

  const bperpMap: Record<string, number | null> = {
    [cands[0].granuleId]: 0,
    [cands[1].granuleId]: 25,
    [cands[2].granuleId]: 210,
    [cands[3].granuleId]: null, // Unknown Bperp must pass through without dropping edge
  };

  const unfiltered = buildSbasThresholdPairs(cands, {
    maxTemporalBaselineDays: null,
    maxPerpBaselineM: null,
  });
  const temporalOnly = buildSbasThresholdPairs(cands, {
    maxTemporalBaselineDays: 48,
    maxPerpBaselineM: null,
  });
  const bothFiltered = buildSbasThresholdPairs(cands, {
    maxTemporalBaselineDays: 48,
    maxPerpBaselineM: 150,
    bperpByGranule: bperpMap,
  });

  // 4 scenes -> C(4,2) = 6 unfiltered pairs
  assert.equal(unfiltered.length, 6);
  // Temporal <= 48d keeps (0,1)=12d, (0,2)=24d, (1,2)=12d, (2,3)=48d -> 4 pairs
  assert.equal(temporalOnly.length, 4);
  // |ΔB⊥| <= 150m drops (0,2) [210m] and (1,2) [185m], keeps (0,1) [25m] and (2,3) [unknown null] -> 2 pairs
  assert.equal(bothFiltered.length, 2);
  const temporalSet = new Set(temporalOnly.map((p) => p.id));
  for (const p of bothFiltered) {
    assert.ok(temporalSet.has(p.id), `Expected monotonic subset inclusion for ${p.id}`);
  }
});

test("extractInsarErrorCode keeps the real machine code without touching the user message", () => {
  // A real shell error keeps its code and its user-visible context text.
  const hyp3Err = { code: "HYP3_UNAUTHORIZED", message_key: "hyp3.error", context: "Earthdata 认证无效或已过期" };
  assert.equal(extractInsarErrorCode(hyp3Err), "HYP3_UNAUTHORIZED");
  assert.equal(extractHyp3ErrorMessage(hyp3Err), "Earthdata 认证无效或已过期");

  const mintpyErr = { code: "MINTPY_ENV_MISSING", message_key: "hyp3.error", context: "未找到包含 MintPy 的科学计算环境。" };
  assert.equal(extractInsarErrorCode(mintpyErr), "MINTPY_ENV_MISSING");
  assert.equal(extractHyp3ErrorMessage(mintpyErr), "未找到包含 MintPy 的科学计算环境。");

  // Whitespace is trimmed, never returned as a bare code.
  assert.equal(extractInsarErrorCode({ code: "  INSAR_UNWRAP_ERROR  " }), "INSAR_UNWRAP_ERROR");

  // Missing / non-string / non-object inputs yield null and never invent a code.
  assert.equal(extractInsarErrorCode({ code: "" }), null);
  assert.equal(extractInsarErrorCode({ code: 42 }), null);
  assert.equal(extractInsarErrorCode({}), null);
  assert.equal(extractInsarErrorCode(new Error("plain error")), null);
  assert.equal(extractInsarErrorCode("HYP3_UNAUTHORIZED"), null);
  assert.equal(extractInsarErrorCode(null), null);
  assert.equal(extractInsarErrorCode(undefined), null);
});
