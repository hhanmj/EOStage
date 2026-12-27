import test from "node:test";
import assert from "node:assert/strict";
import {
  buildBaselineNetworkFromIfgStack,
  countCompletedInsarSteps,
  countValidStackBperp,
  formatPipelineDuration,
  formatSanitizedDirDisplay,
  resolveWorkspacePrepareSubstage,
  sanitizePipelineLogLine,
  summarizeStackLayerCompleteness,
} from "./insarPipelineFormatting.ts";
import type { IfgStackSummary } from "../shell/api/ifgManifest.ts";

function makeStack(overrides?: Partial<IfgStackSummary>): IfgStackSummary {
  return {
    stack_id: "stack-test",
    name: "test-batch",
    source_kind: "hyp3",
    source_deployment: "basic",
    root_dir: "/data/test-batch",
    workspace_dir: null,
    product_count: 2,
    ready_product_count: 2,
    missing_path_count: 0,
    incomplete_layer_count: 0,
    corrupt_count: 0,
    total_bytes: 2048,
    has_conncomp_all: false,
    has_lv_phi_any: false,
    epoch_dates: ["20240101", "20240113", "20240125"],
    duplicate_pair_warnings: [],
    job_types: ["INSAR_ISCE_BURST"],
    geometry_status: "ready",
    geometry_detail: null,
    crs_epsg: 32614,
    common_bounds: [480000, 2120000, 520000, 2160000],
    needs_clip_align: true,
    mintpy_ready: true,
    warnings: [],
    products: [
      {
        product_id: "p1",
        stack_id: "stack-test",
        source_kind: "hyp3",
        display_name: "pair-1",
        original_zip_path: null,
        unpacked_dir: null,
        checksum_sha256: null,
        size_bytes: 1024,
        date1: "20240101",
        date2: "20240113",
        temporal_baseline_days: 12,
        job_type: "INSAR_ISCE_BURST",
        source_job_id: null,
        source_deployment: "basic",
        source_batch_name: "test-batch",
        bperp_m: 35.2,
        layers: {
          unw_phase: true,
          corr: true,
          dem: true,
          lv_theta: true,
          lv_phi: false,
          conncomp: true,
          water_mask: false,
          wrapped_phase: false,
          metadata_txt: true,
          missing_required: [],
          missing_optional: ["conncomp"],
          mintpy_ready: true,
        },
        disk_status: "ready",
        original_zip_exists: false,
        unpacked_dir_exists: true,
        status_detail: null,
        registered_at: "2024-01-26T00:00:00Z",
        last_verified_at: null,
      },
      {
        product_id: "p2",
        stack_id: "stack-test",
        source_kind: "hyp3",
        display_name: "pair-2",
        original_zip_path: null,
        unpacked_dir: null,
        checksum_sha256: null,
        size_bytes: 1024,
        date1: "20240113",
        date2: "20240125",
        temporal_baseline_days: 12,
        job_type: "INSAR_ISCE_BURST",
        source_job_id: null,
        source_deployment: "basic",
        source_batch_name: "test-batch",
        bperp_m: -18.4,
        layers: {
          unw_phase: true,
          corr: true,
          dem: true,
          lv_theta: true,
          lv_phi: false,
          conncomp: false,
          water_mask: false,
          wrapped_phase: false,
          metadata_txt: true,
          missing_required: [],
          missing_optional: ["conncomp"],
          mintpy_ready: true,
        },
        disk_status: "ready",
        original_zip_exists: false,
        unpacked_dir_exists: true,
        status_detail: null,
        registered_at: "2024-01-26T00:00:00Z",
        last_verified_at: null,
      },
    ],
    created_at: "2024-01-26T00:00:00Z",
    updated_at: "2024-01-26T00:00:00Z",
    ...overrides,
  };
}

test("formatPipelineDuration formats sub-second, seconds, and minutes consistently", () => {
  assert.equal(formatPipelineDuration(null), "");
  assert.equal(formatPipelineDuration(undefined), "");
  assert.equal(formatPipelineDuration(-1), "");
  assert.equal(formatPipelineDuration(0), "0.0s");
  assert.equal(formatPipelineDuration(800), "0.8s");
  assert.equal(formatPipelineDuration(46420), "46.4s");
  assert.equal(formatPipelineDuration(60000), "1m 0s");
  assert.equal(formatPipelineDuration(135000), "2m 15s");
});

test("formatSanitizedDirDisplay shows only the safe trailing directory segment", () => {
  assert.equal(formatSanitizedDirDisplay("/Users/alice/EOStage/interferograms"), "…/interferograms");
  assert.equal(formatSanitizedDirDisplay("/Users/alice/EOStage/interferograms///"), "…/interferograms");
  assert.equal(formatSanitizedDirDisplay("C:\\Users\\alice\\data\\hyp3_batch\\"), "…/hyp3_batch");
  assert.equal(formatSanitizedDirDisplay("/Users/alice/.secret"), "<local-path>/");
  assert.equal(formatSanitizedDirDisplay("C:\\"), "<local-path>/");
  assert.equal(formatSanitizedDirDisplay("   "), "<local-path>/");
  assert.equal(formatSanitizedDirDisplay("/"), "<local-path>/");
});

test("sanitizePipelineLogLine strips local paths and annotates UTM REF_LAT/REF_LON meters", () => {
  const wsRes = sanitizePipelineLogLine(
    "loading /data/my-ws/aligned/pair1/foo_unw_phase_clip.tif",
    "/data/my-ws",
  );
  assert.equal(wsRes.text.includes("/data/my-ws"), false);
  assert.equal(wsRes.text, "loading $WS/aligned/pair1/foo_unw_phase_clip.tif");
  assert.equal(wsRes.utmNote, null);

  const absRes = sanitizePipelineLogLine(
    "open /home/alice/archive/sample.h5 and C:\\work\\data\\dem.tif",
  );
  assert.equal(absRes.text.includes("/home/alice"), false);
  assert.equal(absRes.text.includes("C:\\work"), false);
  assert.ok(absRes.text.includes("<local-path>/sample.h5"));
  assert.ok(absRes.text.includes("<local-path>/dem.tif"));

  const utmLat = sanitizePipelineLogLine("'REF_LAT': '2070368.0'");
  assert.equal(utmLat.utmNote, "UTM northing (m)");

  const utmBoth = sanitizePipelineLogLine("REF_LAT=2070368.0, REF_LON=485120.0");
  assert.equal(utmBoth.utmNote, "UTM meters (REF_LAT/REF_LON)");

  const wgs84 = sanitizePipelineLogLine("'REF_LAT': '19.4326', 'REF_LON': '-99.1332'");
  assert.equal(wgs84.utmNote, null);

  // Round-1 Major-4: quoted spaces, /Library, /work, ~/, UNC, and preserving scientific units / URLs
  const quotedSpaces = sanitizePipelineLogLine(
    'open "/Library/Application Support/My InSAR Project/ifgramStack.h5"',
  );
  assert.equal(quotedSpaces.text.includes("/Library"), false);
  assert.equal(quotedSpaces.text.includes("My InSAR Project"), false);
  assert.equal(quotedSpaces.text, 'open "<local-path>/ifgramStack.h5"');

  const miscPosixAndHome = sanitizePipelineLogLine(
    "cache /work/run_1/scratch_dir and ~/docs/notes.txt and \\\\server\\share\\stack\\velocity.h5",
  );
  assert.equal(miscPosixAndHome.text.includes("/work/"), false);
  assert.equal(miscPosixAndHome.text.includes("~/docs"), false);
  assert.equal(miscPosixAndHome.text.includes("\\\\server"), false);
  assert.ok(miscPosixAndHome.text.includes("<local-path>/notes.txt"));
  assert.ok(miscPosixAndHome.text.includes("<local-path>/velocity.h5"));

  const unitsAndUrl = sanitizePipelineLogLine(
    "velocity=-12.4 mm/yr rate=0.02 m/s ref=https://example.org/docs/mintpy",
  );
  assert.ok(unitsAndUrl.text.includes("mm/yr"));
  assert.ok(unitsAndUrl.text.includes("m/s"));
  assert.ok(unitsAndUrl.text.includes("https://example.org/docs/mintpy"));
});

test("resolveWorkspacePrepareSubstage maps probe and clip_align only", () => {
  assert.equal(resolveWorkspacePrepareSubstage("probe"), "probe");
  assert.equal(resolveWorkspacePrepareSubstage("clip_align"), "clip_align");
  assert.equal(resolveWorkspacePrepareSubstage("load_data"), null);
  assert.equal(resolveWorkspacePrepareSubstage(null), null);
});

test("countCompletedInsarSteps includes completed, cached, skipped_cached, and skipped_disabled", () => {
  const done = countCompletedInsarSteps([
    { step: "load_data", status: "completed" },
    { step: "modify_network", status: "skipped_cached" },
    { step: "reference_point", status: "cached" },
    { step: "correct_unwrap_error", status: "skipped_disabled" },
    { step: "invert_network", status: "running" },
    { step: "correct_troposphere", status: "failed" },
  ]);
  assert.deepEqual(done, [
    "load_data",
    "modify_network",
    "reference_point",
    "correct_unwrap_error",
  ]);
});

test("summarizeStackLayerCompleteness reports exact 5-layer counts", () => {
  const stack = makeStack();
  const summary = summarizeStackLayerCompleteness(stack);
  assert.equal(summary.length, 5);
  assert.deepEqual(summary.map((s) => s.key), [
    "unw_phase",
    "corr",
    "dem",
    "lv_theta",
    "conncomp",
  ]);
  assert.equal(summary[0]?.present, 2);
  assert.equal(summary[0]?.complete, true);
  assert.equal(summary[4]?.present, 1);
  assert.equal(summary[4]?.complete, false);
});

test("buildBaselineNetworkFromIfgStack uses real bperp_m and falls back to temporal_only when missing", () => {
  const withBperp = makeStack();
  assert.equal(countValidStackBperp(withBperp), 2);
  const net = buildBaselineNetworkFromIfgStack(withBperp);
  assert.ok(net !== null);
  assert.equal(net.nodes.length, 3);
  assert.equal(net.edges.length, 2);
  assert.equal(net.yMode, "bperp_m");

  const noBperp = makeStack({
    products: withBperp.products.map((p) => ({ ...p, bperp_m: null })),
  });
  assert.equal(countValidStackBperp(noBperp), 0);
  const temporalNet = buildBaselineNetworkFromIfgStack(noBperp);
  assert.ok(temporalNet !== null);
  assert.equal(temporalNet.yMode, "temporal_only");
});
