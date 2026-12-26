import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";
import test from "node:test";
import type { SceneRow } from "./bridge.ts";
import { extractHyp3CandidateFromScene, type Hyp3TrackedJob } from "../shell/api/hyp3.ts";
import {
  BASELINE_PLOT_PALETTE,
  buildInsarBaselineNetwork,
  buildMultiBurstDateNetworkInputs,
  buildTrackDateNetworkInputs,
  COHERENCE_VMAX,
  COHERENCE_VMIN,
  extractPerpendicularBaselineM,
  formatGammaBperpFile,
  generateJournalBaselinePythonScript,
  generateMintpyPrepBundle,
  groupCandidatesIntoTrackStacks,
  groupMintpyReadyBatches,
  lerpCoherenceColor,
  parseCoherenceTableText,
  renderDualOrbitPublicationSvg,
  renderPublicationBaselineSvg,
  serializeCoherenceTableText,
} from "./insarBaselinePlot.ts";

function makeBurstScene(dateIso: string, hash: string, bperp?: number): SceneRow {
  const compact = dateIso.slice(0, 10).replace(/-/g, "");
  const name = `S1_136231_IW2_${compact}T022312_VV_${hash}-BURST`;
  return {
    product_key: `ASF::SLC-BURST::${name}`,
    scene_id: `ASF::SLC-BURST::${name}`,
    platform: "SENTINEL-1A",
    product_type: "SLC",
    processing_level: "BURST",
    beam_mode: "IW",
    polarization: "VV",
    acquisition_datetime: dateIso,
    relative_orbit: 42,
    path: 42,
    frame: 120,
    orbit_direction: "ASCENDING",
    has_url: true,
    native_metadata: bperp !== undefined ? { perpendicularBaseline: bperp } : undefined,
  };
}

test("extractPerpendicularBaselineM returns real metadata or null without fabricating", () => {
  assert.equal(extractPerpendicularBaselineM(makeBurstScene("2025-01-01T02:23:12Z", "AAAA")), null);
  assert.equal(
    extractPerpendicularBaselineM(makeBurstScene("2025-01-01T02:23:12Z", "AAAA", -42.5)),
    -42.5
  );
  assert.equal(
    extractPerpendicularBaselineM({
      scene_id: "x",
      native_metadata: { properties: { bperp: "18.25" } },
    } as SceneRow),
    18.25
  );
});

test("buildInsarBaselineNetwork computes BFS connectivity, orbit_lane vs bperp_m, and coherence vs temporal coloring", () => {
  const s1 = makeBurstScene("2025-01-01T02:23:12Z", "AA01");
  const s2 = makeBurstScene("2025-01-13T02:23:12Z", "AA02");
  const s3 = makeBurstScene("2025-01-25T02:23:12Z", "AA03");
  const s4 = makeBurstScene("2025-08-01T02:23:12Z", "AA04");

  const candidates = [s1, s2, s3, s4]
    .map((s) => extractHyp3CandidateFromScene(s)!)
    .filter(Boolean);

  // Connected chain across s1-s2-s3, disconnected isolated node s4 (temporal filtered edge s3->s4)
  const disconnected = buildInsarBaselineNetwork({
    candidates,
    includedPairs: [
      { id: `${candidates[0].granuleId}::${candidates[1].granuleId}`, refId: candidates[0].granuleId, secId: candidates[1].granuleId, temporalDays: 12 },
      { id: `${candidates[1].granuleId}::${candidates[2].granuleId}`, refId: candidates[1].granuleId, secId: candidates[2].granuleId, temporalDays: 12 },
    ],
    excludedPairs: [
      { id: `${candidates[2].granuleId}::${candidates[3].granuleId}`, refId: candidates[2].granuleId, secId: candidates[3].granuleId, temporalDays: 188, status: "filtered_temporal" },
    ],
  });

  assert.equal(disconnected.yMode, "temporal_only");
  assert.equal(disconnected.colorMode, "monochrome");
  assert.equal(disconnected.isConnected, false);
  assert.equal(disconnected.componentCount, 2);
  assert.deepEqual(disconnected.isolatedNodeIds, [candidates[3].granuleId]);
  assert.equal(disconnected.filteredTemporalCount, 1);

  // Connected with explicit Bperp + coherence values
  const withBperpAndCoh = buildInsarBaselineNetwork({
    candidates: candidates.slice(0, 3),
    includedPairs: [
      { id: "p1", refId: candidates[0].granuleId, secId: candidates[1].granuleId, temporalDays: 12 },
      { id: "p2", refId: candidates[1].granuleId, secId: candidates[2].granuleId, temporalDays: 12 },
    ],
    perpendicularBaselines: {
      [candidates[0].granuleId]: 0,
      [candidates[1].granuleId]: 38,
      [candidates[2].granuleId]: -24,
    },
    pairCoherences: {
      p1: 0.78,
      p2: 0.42,
    },
  });

  assert.equal(withBperpAndCoh.yMode, "bperp_m");
  assert.equal(withBperpAndCoh.colorMode, "coherence");
  assert.equal(withBperpAndCoh.isConnected, true);
  assert.equal(withBperpAndCoh.componentCount, 1);
  assert.equal(withBperpAndCoh.isolatedNodeIds.length, 0);
  assert.notEqual(withBperpAndCoh.edges[0].color, withBperpAndCoh.edges[1].color);

  const svg = renderPublicationBaselineSvg(disconnected, {
    title: "Hefei Test Network",
    showIndices: true,
  });
  assert.ok(svg.startsWith("<?xml version=\"1.0\""));
  assert.ok(svg.includes("Hefei Test Network"));
  assert.ok(svg.includes("stroke-dasharray=\"5 4\""));
  assert.ok(svg.includes(BASELINE_PLOT_PALETTE.teal));

  const gammaTxt = formatGammaBperpFile(withBperpAndCoh);
  assert.ok(gammaTxt.includes("20250101"));
  assert.ok(gammaTxt.includes("20250113"));
  assert.equal(gammaTxt.trim().split("\n").length, 2);
  assert.equal(gammaTxt.trim().split("\n")[0].trim().split(/\s+/).length, 9);

  const py = generateJournalBaselinePythonScript(withBperpAndCoh, {
    jobName: "hefei-s1",
    jobType: "INSAR_ISCE_BURST",
    trackLabel: "Path 42 · ASC",
  });
  assert.ok(py.includes("--coh-file"));
  assert.ok(py.includes("--coh-thresh"));
  assert.ok(py.includes("EMBEDDED_GAMMA_BPERP_1"));
  assert.ok(py.includes("20250101"));
  assert.ok(py.includes("def plot_baseline_network("));
});

test("groupMintpyReadyBatches & generateMintpyPrepBundle group ready products and emit valid cfg/prep script", () => {
  const jobs: Hyp3TrackedJob[] = [
    {
      deployment: "basic",
      last_synced_at: "2026-11-23T02:00:00Z",
      job: {
        job_id: "2485cda2-5c4e-4a29-8782-2392075a7327",
        job_type: "INSAR_ISCE_BURST",
        name: "eostage-live-20261122",
        status_code: "SUCCEEDED",
        job_parameters: {},
        files: [{ filename: "S1_303048_IW2_20261031_20261112_VV_INT80_1D30.zip", url: "https://d3gm2hf49xd6jj.cloudfront.net/x.zip" }],
      },
      local_downloads: {
        "S1_303048_IW2_20261031_20261112_VV_INT80_1D30.zip": {
          saved_path: "/tmp/x.zip",
          bytes_written: 15833684,
          downloaded_at: "2026-11-23T02:10:00Z",
          exists_on_disk: true,
          product_manifest: {
            job_type: "INSAR_ISCE_BURST",
            total_entries: 14,
            layers: [],
            missing_required: [],
            degraded_optional: [],
            mintpy_ready: true,
            mintpy_has_conncomp: true,
            valid: true,
          },
        },
      },
    },
  ];

  const grouped = groupMintpyReadyBatches(jobs);
  assert.equal(grouped.length, 1);
  assert.equal(grouped[0].batchName, "eostage-live-20261122");
  assert.equal(grouped[0].readyCount, 1);
  assert.equal(grouped[0].hasConncompAll, true);

  const gacosBundle = generateMintpyPrepBundle("eostage-live-20261122", { useGacos: true });
  assert.ok(gacosBundle.cfgText.includes("mintpy.load.processor         = hyp3"));
  assert.ok(gacosBundle.cfgText.includes("mintpy.troposphericDelay.method = gacos"));
  assert.ok(gacosBundle.cfgText.includes("mintpy.solidEarthTides        = no"));
  assert.ok(
    gacosBundle.cfgText.includes(
      "mintpy.load.unwFile           = ./aligned_eostage-live-20261122/[!.]*/[!.]*_unw_phase_clip.tif"
    )
  );
  assert.ok(
    gacosBundle.cfgText.includes(
      "mintpy.load.corFile           = ./aligned_eostage-live-20261122/[!.]*/[!.]*_corr_clip.tif"
    )
  );
  assert.ok(
    gacosBundle.cfgText.includes(
      "mintpy.load.connCompFile      = ./aligned_eostage-live-20261122/[!.]*/[!.]*_conncomp_clip.tif"
    )
  );
  assert.ok(!gacosBundle.cfgText.includes("/*/*"));
  assert.ok(!gacosBundle.cfgText.includes("**_"));
  assert.ok(gacosBundle.prepScriptText.includes("import os"));
  assert.ok(gacosBundle.prepScriptText.includes("if root.is_symlink() or not root.is_dir():"));
  assert.ok(gacosBundle.prepScriptText.includes("os.walk(root, followlinks=False)"));
  assert.ok(gacosBundle.prepScriptText.includes("if Path(dirpath).is_symlink():"));
  assert.ok(!gacosBundle.prepScriptText.includes("remove_appledouble_sidecars(args.input_dir)"));
  assert.ok(gacosBundle.prepScriptText.includes("remove_appledouble_sidecars(args.work_dir)"));
  assert.ok(gacosBundle.prepScriptText.includes("gdal.Warp"));

  const pyapsBundle = generateMintpyPrepBundle("eostage-live-20261122", { useGacos: false });
  assert.ok(pyapsBundle.cfgText.includes("mintpy.troposphericDelay.method = pyaps"));
  assert.ok(pyapsBundle.cfgText.includes("mintpy.solidEarthTides        = no"));
  assert.ok(
    pyapsBundle.cfgText.includes(
      "mintpy.load.demFile           = ./aligned_eostage-live-20261122/[!.]*/[!.]*_dem_clip.tif"
    )
  );

  // Runtime check: generated prep script blocks top-level symlinks and leaves external --input-dir untouched.
  const pyCheck = `
import importlib.util, sys, tempfile, types
from pathlib import Path

osgeo = types.ModuleType("osgeo")
gdal = types.ModuleType("osgeo.gdal")
gdal.GA_ReadOnly = 0
gdal.UseExceptions = lambda: None
osgeo.gdal = gdal
sys.modules["osgeo"] = osgeo
sys.modules["osgeo.gdal"] = gdal

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    script = root / "prepare_hyp3_for_mintpy.py"
    script.write_text(sys.stdin.read(), encoding="utf-8")
    spec = importlib.util.spec_from_file_location("ui_mintpy_prep", script)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)

    ext = root / "ext_target"
    ext.mkdir()
    ext_sidecar = ext / "._keep.pdf"
    ext_sidecar.write_text("keep")
    sym = root / "sym_root"
    sym.symlink_to(ext)
    assert mod.remove_appledouble_sidecars(sym) == 0
    assert ext_sidecar.is_file()

    work = root / "work"
    work.mkdir()
    (work / "._stale.tif").write_text("drop")
    (work / "nested_sym").symlink_to(ext)
    assert mod.remove_appledouble_sidecars(work) == 1
    assert ext_sidecar.is_file()
    assert not (work / "._stale.tif").exists()

    ext_in = root / "ext_input"
    ext_in.mkdir()
    in_sidecar = ext_in / "._user_input.zip"
    in_sidecar.write_text("keep")
    (work / "._stale2.tif").write_text("drop")
    (work / "dummy_corr.tif").write_text("real")
    mod.extract_zips = lambda _inp, _unzip: [work]
    mod.compute_common_bounds = lambda _corrs: ((0.0, 0.0, 1.0, 1.0), "EPSG:4326", 1.0, 1.0)
    mod.gdal.Warp = lambda *_args, **_kwargs: None
    old_argv = sys.argv
    try:
        sys.argv = ["prepare_hyp3_for_mintpy.py", "--input-dir", str(ext_in), "--work-dir", str(work)]
        mod.main()
    finally:
        sys.argv = old_argv
    assert in_sidecar.is_file()
    assert not (work / "._stale2.tif").exists()
`;
  execFileSync("python3", ["-c", pyCheck], {
    input: gacosBundle.prepScriptText,
    stdio: ["pipe", "pipe", "pipe"],
  });
});

test("groupCandidatesIntoTrackStacks & buildTrackDateNetworkInputs separate tracks and draw straight physical Bperp lines", () => {
  const mk = (
    orbit: number,
    burstId: string,
    date: string,
    pol: "VV" | "VH" = "VV",
    bperp?: number
  ): SceneRow => ({
    product_key: `ASF::SLC-BURST::S1_${burstId}_IW2_${date.slice(0, 10).replace(/-/g, "")}T022312_${pol}_AA01-BURST`,
    scene_id: `ASF::SLC-BURST::S1_${burstId}_IW2_${date.slice(0, 10).replace(/-/g, "")}T022312_${pol}_AA01-BURST`,
    platform: "SENTINEL-1A",
    product_type: "SLC",
    processing_level: "BURST",
    beam_mode: "IW",
    polarization: pol,
    acquisition_datetime: date,
    relative_orbit: orbit,
    path: orbit,
    frame: 120,
    orbit_direction: "ASCENDING",
    has_url: true,
    native_metadata: bperp !== undefined ? { perpendicularBaseline: bperp } : undefined,
  });

  // Path 40 (3 dates x 2 bursts) + Path 142 (2 dates x 2 bursts) + cross-pol VH on Path 40
  const scenes: SceneRow[] = [
    mk(40, "100001", "2026-09-01T02:23:12Z", "VV", 0),
    mk(40, "100002", "2026-09-01T02:23:15Z", "VV", 0),
    mk(40, "100001", "2026-09-13T02:23:12Z", "VV", 48),
    mk(40, "100002", "2026-09-13T02:23:15Z", "VV", 48),
    mk(40, "100001", "2026-09-25T02:23:12Z", "VV", -142),
    mk(40, "100002", "2026-09-25T02:23:15Z", "VV", -142),
    mk(142, "200001", "2026-09-08T02:23:12Z", "VV", 0),
    mk(142, "200001", "2026-09-20T02:23:12Z", "VV", -30),
    mk(40, "100001", "2026-09-01T02:23:12Z", "VH", 0),
    mk(40, "100001", "2026-09-13T02:23:12Z", "VH", 48),
  ];

  const cands = scenes.map((s) => extractHyp3CandidateFromScene(s)!);
  const stacks = groupCandidatesIntoTrackStacks(cands);
  assert.equal(stacks.length, 3);
  assert.equal(stacks[0].relativeOrbit, 40);
  assert.equal(stacks[0].dateCount, 3);
  assert.equal(stacks[0].burstCount, 2);

  // Pair inside Path 40 VV plus an extraneous VH pair on same dates (must be filtered by stackGranuleIds!)
  const p40VV = stacks[0];
  const vhCand1 = cands[8];
  const vhCand2 = cands[9];
  const bperpMap: Record<string, number | null> = {};
  for (const c of p40VV.candidates) {
    bperpMap[c.granuleId] = extractPerpendicularBaselineM(scenes.find((s) => s.scene_id!.endsWith(c.granuleId))!) ?? null;
  }

  const d0 = p40VV.candidatesByDate["2026-09-01"][0];
  const d1 = p40VV.candidatesByDate["2026-09-13"][0];
  const d2 = p40VV.candidatesByDate["2026-09-25"][0];

  const inputs = buildTrackDateNetworkInputs({
    stack: p40VV,
    includedPairs: [
      { id: `${d0.granuleId}::${d1.granuleId}`, reference: d0, secondary: d1, temporalDays: 12 },
      { id: `${vhCand1.granuleId}::${vhCand2.granuleId}`, reference: vhCand1, secondary: vhCand2, temporalDays: 12 },
    ],
    unfilteredPairs: [
      { id: `${d0.granuleId}::${d1.granuleId}`, reference: d0, secondary: d1, temporalDays: 12 },
      { id: `${d1.granuleId}::${d2.granuleId}`, reference: d1, secondary: d2, temporalDays: 12 },
      { id: `${vhCand1.granuleId}::${vhCand2.granuleId}`, reference: vhCand1, secondary: vhCand2, temporalDays: 12 },
    ],
    excludedPairIds: new Set(),
    bperpByGranule: bperpMap,
    maxTemporalDays: 200,
    maxPerpBaselineM: 120,
  });

  // Multiple bursts on same date collapse to exactly 1 epoch node per date (3 nodes, not 6)
  assert.equal(inputs.epochNodes.length, 3);
  // |48 - (-142)| = 190 m > 120 m => marked filtered_bperp
  const filteredBperp = inputs.excludedPairs.filter((e) => e.status === "filtered_bperp");
  assert.equal(filteredBperp.length, 1);

  // Multi-burst stack isolation smoke check
  const mbInputs = buildMultiBurstDateNetworkInputs({
    stack: p40VV,
    includedPairs: [],
    unfilteredPairs: [
      {
        id: "vh-only",
        referenceDate: "2026-09-01",
        secondaryDate: "2026-09-13",
        referenceIds: [vhCand1.granuleId],
        secondaryIds: [vhCand2.granuleId],
        temporalDays: 12,
      },
    ],
    excludedPairIds: new Set(),
    bperpByGranule: bperpMap,
  });
  assert.equal(mbInputs.includedPairs.length + mbInputs.excludedPairs.length, 0);

  const net = buildInsarBaselineNetwork({
    candidates: inputs.epochNodes,
    includedPairs: inputs.includedPairs,
    excludedPairs: inputs.excludedPairs,
    perpendicularBaselines: inputs.perpendicularBaselines,
    referenceNodeId: inputs.epochNodes[1].granuleId,
  });

  assert.equal(net.yMode, "bperp_m");
  assert.ok(net.zeroLineY !== null);
  assert.equal(net.nodes[1].isReference, true);
  assert.equal(net.filteredBperpCount, 1);
  for (const edge of net.edges) {
    assert.ok(edge.pathD.startsWith("M "), `expected straight line pathD, got ${edge.pathD}`);
    assert.ok(edge.pathD.includes(" L "), `expected straight L segment in ${edge.pathD}`);
    assert.ok(
      edge.cx >= net.plotBox.left && edge.cx <= net.plotBox.right &&
      edge.cy >= net.plotBox.top && edge.cy <= net.plotBox.bottom
    );
  }

  const svg = renderPublicationBaselineSvg(net, { title: "Hefei Path 40 SBAS" });
  assert.ok(svg.includes('<clipPath id="eoStagePlotClip">'));
  assert.ok(svg.includes('clip-path="url(#eoStagePlotClip)"'));

  const py = generateJournalBaselinePythonScript(net, {
    jobName: "hefei-sbas",
    jobType: "INSAR_ISCE_BURST",
    trackLabel: p40VV.label,
    maxPerpBaselineM: 120,
  });
  assert.ok(py.includes("def plot_baseline_network("));
  assert.ok(py.includes("EMBEDDED_GAMMA_BPERP_1"));
  assert.ok(py.includes("Path 40"));
});

test("coherence table parser, 5-stop ramp, coherence filter, and dual-orbit publication SVG work cleanly", () => {
  assert.equal(COHERENCE_VMIN, 0.2);
  assert.equal(COHERENCE_VMAX, 0.95);
  assert.equal(lerpCoherenceColor(0.2).toLowerCase(), "#d89b72");
  assert.equal(lerpCoherenceColor(0.95).toLowerCase(), "#10475c");

  const parsed = parseCoherenceTableText(
    "# header comment\n20260901 20260913 0.78\n2026-09-13\t2026-09-25\t0.32\ninvalid row\n20260901,20260925,0.65\n"
  );
  assert.equal(parsed.count, 3);
  assert.equal(parsed.skipped, 1);
  assert.equal(parsed.table["2026-09-01::2026-09-13"], 0.78);
  const serialized = serializeCoherenceTableText(parsed.table);
  assert.ok(serialized.includes("0.7800"));

  const mk = (orbit: number, date: string, bperp: number): SceneRow => ({
    product_key: `ASF::SLC-BURST::S1_${orbit}0001_IW2_${date.slice(0, 10).replace(/-/g, "")}T022312_VV_AA01-BURST`,
    scene_id: `ASF::SLC-BURST::S1_${orbit}0001_IW2_${date.slice(0, 10).replace(/-/g, "")}T022312_VV_AA01-BURST`,
    platform: "SENTINEL-1A",
    product_type: "SLC",
    processing_level: "BURST",
    beam_mode: "IW",
    polarization: "VV",
    acquisition_datetime: date,
    relative_orbit: orbit,
    path: orbit,
    frame: 120,
    orbit_direction: orbit === 40 ? "ASCENDING" : "DESCENDING",
    has_url: true,
    native_metadata: { perpendicularBaseline: bperp },
  });

  const s1 = extractHyp3CandidateFromScene(mk(40, "2026-09-01T02:23:12Z", 0))!;
  const s2 = extractHyp3CandidateFromScene(mk(40, "2026-09-13T02:23:12Z", 45))!;
  const s3 = extractHyp3CandidateFromScene(mk(40, "2026-09-25T02:23:12Z", -30))!;
  const stacks = groupCandidatesIntoTrackStacks([s1, s2, s3]);
  const inputsCoh = buildTrackDateNetworkInputs({
    stack: stacks[0],
    includedPairs: [
      { id: `${s1.granuleId}::${s2.granuleId}`, reference: s1, secondary: s2, temporalDays: 12 },
      { id: `${s2.granuleId}::${s3.granuleId}`, reference: s2, secondary: s3, temporalDays: 12 },
    ],
    unfilteredPairs: [
      { id: `${s1.granuleId}::${s2.granuleId}`, reference: s1, secondary: s2, temporalDays: 12 },
      { id: `${s2.granuleId}::${s3.granuleId}`, reference: s2, secondary: s3, temporalDays: 12 },
    ],
    excludedPairIds: new Set(),
    bperpByGranule: { [s1.granuleId]: 0, [s2.granuleId]: 45, [s3.granuleId]: -30 },
  });

  const netFiltered = buildInsarBaselineNetwork({
    candidates: inputsCoh.epochNodes,
    includedPairs: inputsCoh.includedPairs,
    perpendicularBaselines: inputsCoh.perpendicularBaselines,
    pairCoherences: parsed.table,
    coherenceThreshold: 0.5,
  });
  assert.equal(netFiltered.colorMode, "coherence");
  assert.equal(netFiltered.includedCount, 1);
  assert.equal(netFiltered.edges.filter((e) => e.status === "filtered_coherence").length, 1);

  const netA = buildInsarBaselineNetwork({
    candidates: [s1, s2, s3],
    includedPairs: [{ id: "a1", refId: s1.granuleId, secId: s2.granuleId, temporalDays: 12 }],
    perpendicularBaselines: { [s1.granuleId]: 0, [s2.granuleId]: 45, [s3.granuleId]: -30 },
    lineColor: BASELINE_PLOT_PALETTE.blue,
  });
  const d1 = extractHyp3CandidateFromScene(mk(142, "2026-09-08T10:11:00Z", 0))!;
  const d2 = extractHyp3CandidateFromScene(mk(142, "2026-09-20T10:11:00Z", -61.9))!;
  const netB = buildInsarBaselineNetwork({
    candidates: [d1, d2],
    includedPairs: [{ id: "b1", refId: d1.granuleId, secId: d2.granuleId, temporalDays: 12 }],
    perpendicularBaselines: { [d1.granuleId]: 0, [d2.granuleId]: -61.9 },
    lineColor: BASELINE_PLOT_PALETTE.teal,
  });

  const dualSvg = renderDualOrbitPublicationSvg(netA, netB, {
    label1: "Ascending Path 40",
    label2: "Descending Path 142",
    showIndices: true,
  });
  assert.ok(dualSvg.includes("Ascending Path 40"));
  assert.ok(dualSvg.includes("Descending Path 142"));
  assert.ok(dualSvg.includes("eoStagePlotClip"));
  assert.ok(dualSvg.includes(">a<"));
  assert.ok(dualSvg.includes(">b<"));
});
