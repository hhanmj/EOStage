import assert from "node:assert/strict";
import test from "node:test";
import { setCurrentLocale } from "../../i18n/index.ts";
import {
  isSentinel1BurstTask,
  nisarTaskHierarchyMeta,
  taskMultiframeSynthesisSummary,
  taskProductBadgeMeta,
  taskScienceParamSummary,
  taskStitchMeta,
  type NisarTaskClassificationInput,
} from "../../components/desktop/downloadFilterLogic.ts";
import { parseTaskCardSummaryV1 } from "../../lib/taskCardSummaryParser.ts";
import type { TaskCardSummaryV1, TaskCardSummaryValueList } from "../../lib/generated/v3-contracts.ts";

function vlist(values: string[], total?: number): TaskCardSummaryValueList {
  return { values, total_unique_count: total ?? values.length };
}

function emptyCardSummary(overrides: Partial<TaskCardSummaryV1> = {}): TaskCardSummaryV1 {
  return {
    schema_version: 1,
    single_scene_name: null,
    is_nisar_subset: false,
    nisar_bands: vlist([]),
    nisar_bands_complete: false,
    nisar_product_types: vlist([]),
    nisar_product_types_complete: false,
    is_burst_task: false,
    burst_logical_count: null,
    burst_completed_count: null,
    nisar_frequencies: vlist([]),
    nisar_polarizations: vlist([]),
    orbit_directions: vlist([]),
    relative_orbits: vlist([]),
    nisar_subset: null,
    sar_modes: vlist([]),
    sar_subswaths: vlist([]),
    sar_polarizations: vlist([]),
    optical_platforms: vlist([]),
    optical_bands: vlist([]),
    optical_has_full_product: false,
    optical_is_band_delivery: false,
    dem_resolutions: vlist([]),
    dem_vertical_datum: null,
    dem_formats: vlist([]),
    dem_deliverables: null,
    atmo_variables: vlist([]),
    atmo_utc_times: vlist([]),
    atmo_formats: vlist([]),
    atmo_date_count: 0,
    stitch_outcome: null,
    ...overrides,
  };
}

const LOCALES = ["zh-CN", "en", "ja"] as const;

interface ParityCase {
  name: string;
  legacyTask: NisarTaskClassificationInput;
  materializedTask: NisarTaskClassificationInput;
  expectNull?: boolean;
}

const CASES: ParityCase[] = [
  {
    name: "Sentinel-1 IW SLC",
    legacyTask: {
      dataset: "SENTINEL-1",
      source_provider_id: "asf.sentinel1",
      task_type: "sentinel1_slc",
      items: [
        {
          metadata: {
            beam_mode: "IW",
            polarization: "VV+VH",
            flight_direction: "ASCENDING",
            relative_orbit: 42,
          },
        },
      ],
    },
    materializedTask: {
      dataset: "SENTINEL-1",
      source_provider_id: "asf.sentinel1",
      task_type: "sentinel1_slc",
      card_summary: emptyCardSummary({
        sar_modes: vlist(["IW"]),
        sar_polarizations: vlist(["VV+VH"]),
        orbit_directions: vlist(["ascending"]),
        relative_orbits: vlist(["42"]),
      }),
    },
  },
  {
    name: "Sentinel-1 SLC-BURST",
    legacyTask: {
      dataset: "SLC-BURST",
      source_provider_id: "asf.sentinel1",
      items: [
        {
          display_name: "S1_123456_IW2_20261001T000000_VV_ABCD-BURST",
          metadata: {
            dataset: "SLC-BURST",
            product_family: "BURST",
            burst: { subswath: "IW2" },
            polarization: "VV",
            flight_direction: "DESCENDING",
            relative_orbit: 113,
          },
        },
      ],
    },
    materializedTask: {
      dataset: "SLC-BURST",
      source_provider_id: "asf.sentinel1",
      card_summary: emptyCardSummary({
        is_burst_task: true,
        sar_modes: vlist(["IW"]),
        sar_subswaths: vlist(["IW2"]),
        sar_polarizations: vlist(["VV"]),
        orbit_directions: vlist(["descending"]),
        relative_orbits: vlist(["113"]),
      }),
    },
  },
  {
    name: "Sentinel-1 GRD",
    legacyTask: {
      dataset: "SENTINEL-1",
      source_provider_id: "asf.sentinel1",
      task_type: "sentinel1_grd",
      items: [
        {
          display_name: "S1A_IW_GRDH_1SDV_20261001T000000_050000_060000_ABCD",
          metadata: { relative_orbit: 77, flight_direction: "ASCENDING" },
        },
      ],
    },
    materializedTask: {
      dataset: "SENTINEL-1",
      source_provider_id: "asf.sentinel1",
      task_type: "sentinel1_grd",
      card_summary: emptyCardSummary({
        sar_modes: vlist(["IW"]),
        sar_polarizations: vlist(["VV+VH"]),
        orbit_directions: vlist(["ascending"]),
        relative_orbits: vlist(["77"]),
      }),
    },
  },
  {
    name: "NISAR L-Band Full Scene",
    legacyTask: {
      dataset: "NISAR",
      source_provider_id: "asf.nisar",
      items: [
        {
          display_name: "NISAR_L1_PR_RSLC_001_042_A_001_2005_DHDH_A_20261001T000000_20261001T000010_P00001_F_F_J_001",
          metadata: {
            dataset: "NISAR",
            processing_level: "RSLC",
          },
        },
      ],
    },
    materializedTask: {
      dataset: "NISAR",
      source_provider_id: "asf.nisar",
      card_summary: emptyCardSummary({
        nisar_bands: vlist(["L-Band"]),
        nisar_bands_complete: true,
        nisar_product_types: vlist(["RSLC"]),
        nisar_product_types_complete: true,
        nisar_frequencies: vlist(["A+B"]),
        nisar_polarizations: vlist(["HH+HV"]),
        orbit_directions: vlist(["ascending"]),
        relative_orbits: vlist(["42"]),
      }),
    },
  },
  {
    name: "NISAR S-Band Subset",
    legacyTask: {
      dataset: "NISAR",
      source_provider_id: "open_geodata.bhoonidhi_sband_products",
      task_type: "nisar_subset",
      items: [
        {
          display_name: "NISAR_S2_PR_GCOV_001_010_D_001_2005_SHNA_A",
          metadata: {
            delivery_kind: "remote_derived_subset_v2",
            processing_level: "GCOV",
            nisar_subset_prepared_intent_v2_envelope: {
              selected_frequencies: ["A"],
              selected_polarizations: ["HH", "HV"],
            },
          },
        },
      ],
    },
    materializedTask: {
      dataset: "NISAR",
      source_provider_id: "open_geodata.bhoonidhi_sband_products",
      task_type: "nisar_subset",
      card_summary: emptyCardSummary({
        is_nisar_subset: true,
        nisar_bands: vlist(["S-Band"]),
        nisar_bands_complete: true,
        nisar_product_types: vlist(["GCOV"]),
        nisar_product_types_complete: true,
        nisar_subset: {
          frequencies: vlist(["A"]),
          polarizations: vlist(["HH+HV"]),
          layers: vlist([]),
        },
      }),
    },
  },
  {
    name: "NISAR HDF5 Subset external http_range without v2 envelope",
    legacyTask: {
      dataset: "nisar_hdf5_subset",
      source_provider_id: "open_geodata.nisar_hdf5_subset",
      items: [
        {
          display_name: "NISAR_L1_PR_RSLC_001_042_A_001_2005_DHDH_A",
          metadata: {
            dataset: "nisar_hdf5_subset",
            band: "L-Band",
            processing_level: "RSLC",
            subset_execution_mode: "http_range",
            nisar_subset_transfer_mode: "remote_range",
            subset_frequencies: ["A"],
            subset_datasets: [
              "/science/LSAR/RSLC/swaths/frequencyA/HH",
              "/science/LSAR/RSLC/swaths/frequencyA/HV",
            ],
            nisar_rslc_concat_adjacent_frames: true,
          },
        },
      ],
    },
    materializedTask: {
      dataset: "nisar_hdf5_subset",
      source_provider_id: "open_geodata.nisar_hdf5_subset",
      task_type: "nisar_subset",
      card_summary: emptyCardSummary({
        is_nisar_subset: true,
        nisar_bands: vlist(["L-Band"]),
        nisar_bands_complete: true,
        nisar_product_types: vlist(["RSLC"]),
        nisar_product_types_complete: true,
        nisar_subset: {
          frequencies: vlist(["A"]),
          polarizations: vlist(["HH+HV"]),
          layers: vlist([]),
        },
        stitch_outcome: {
          mode: "rslc_concat",
          status: "planned",
          has_canonical_output: false,
          constituent_frames: [],
          frame_span: null,
          frame_count: null,
          scene_count: null,
        },
      }),
    },
  },
  {
    name: "Optical Sentinel-2 & Landsat (no cloud cover)",
    legacyTask: {
      dataset: "SENTINEL-2",
      source_provider_id: "element84.earth-search",
      frozen_search_params: { selected_bands: ["B04", "cloud_cover", "B08", "SCL"] },
      items: [
        {
          metadata: { platform: "SENTINEL-2A" },
          display_name: "S2A_MSIL2A_20261001_B04.jp2",
        },
      ],
    },
    materializedTask: {
      dataset: "SENTINEL-2",
      source_provider_id: "element84.earth-search",
      card_summary: emptyCardSummary({
        optical_platforms: vlist(["S2A"]),
        optical_bands: vlist(["B04", "B08", "SCL"]),
      }),
    },
  },
  {
    name: "Optical Full Archive Product",
    legacyTask: {
      dataset: "optical.landsat.c2.l2",
      source_provider_id: "usgs.landsat",
      items: [
        {
          metadata: { platform: "LC08", full_product: true },
          display_name: "LC08_L2SP_123039_20261001_02_T1",
        },
      ],
    },
    materializedTask: {
      dataset: "optical.landsat.c2.l2",
      source_provider_id: "usgs.landsat",
      card_summary: emptyCardSummary({
        optical_platforms: vlist(["L8"]),
        optical_has_full_product: true,
      }),
    },
  },
  {
    name: "DEM Convert with WGS84 Ellipsoid + SARscape deliverables",
    legacyTask: {
      category: "dem_convert",
      dataset: "COP30",
      source_provider_id: "DEM.COP30.V1",
      items: [
        {
          metadata: { convert_to_wgs84_ellipsoid: true, export_sarscape: true },
        },
      ],
    },
    materializedTask: {
      category: "dem_convert",
      dataset: "COP30",
      source_provider_id: "DEM.COP30.V1",
      card_summary: emptyCardSummary({
        dem_resolutions: vlist(["30m"]),
        dem_vertical_datum: "wgs84_ellipsoid",
        dem_formats: vlist(["GeoTIFF", "SARscape"]),
        dem_deliverables: {
          has_raw_dem: true,
          has_ellipsoid_dem: true,
          has_sarscape_dem: true,
          has_geotiff: true,
        },
      }),
    },
  },
  {
    name: "Atmosphere GACOS",
    legacyTask: {
      dataset: "GACOS",
      source_provider_id: "gacos.Newcastle",
      frozen_search_params: { utc_hour: 6, dates: ["2026-10-01", "2026-10-02"] },
      items: [
        {
          metadata: { output_format: "binary" },
        },
      ],
    },
    materializedTask: {
      dataset: "GACOS",
      source_provider_id: "gacos.Newcastle",
      card_summary: emptyCardSummary({
        atmo_utc_times: vlist(["06:00 UTC"]),
        atmo_formats: vlist(["Binary (.ztd)"]),
        atmo_date_count: 2,
      }),
    },
  },
  {
    name: "Atmosphere ERA5",
    legacyTask: {
      dataset: "ERA5",
      source_provider_id: "cds.era5",
      frozen_search_params: { variables: ["t2m", "sp"], utc_hour: 12, dates: ["2026-10-01"] },
      items: [{ metadata: { output_format: "geotiff" } }],
    },
    materializedTask: {
      dataset: "ERA5",
      source_provider_id: "cds.era5",
      card_summary: emptyCardSummary({
        atmo_variables: vlist(["t2m", "sp"]),
        atmo_utc_times: vlist(["12:00 UTC"]),
        atmo_formats: vlist(["GeoTIFF"]),
        atmo_date_count: 1,
      }),
    },
  },
  {
    name: "Precision Orbit AUX_POEORB",
    legacyTask: {
      auxiliary_kind: "AUX_POEORB",
      dataset: "POEORB",
      source_provider_id: "orbit.sentinel-1.poeorb.v1",
      items: [{ display_name: "S1A_OPER_AUX_POEORB.EOF" }],
    },
    materializedTask: {
      auxiliary_kind: "AUX_POEORB",
      dataset: "POEORB",
      source_provider_id: "orbit.sentinel-1.poeorb.v1",
      card_summary: emptyCardSummary(),
    },
    expectNull: true,
  },
];

test("6-family golden parity between materialized card_summary and legacy item path across zh-CN / en / ja", () => {
  try {
    for (const locale of LOCALES) {
      setCurrentLocale(locale);
      for (const entry of CASES) {
        const legacySummary = taskScienceParamSummary(entry.legacyTask);
        const materializedSummary = taskScienceParamSummary(entry.materializedTask);
        assert.strictEqual(
          materializedSummary,
          legacySummary,
          `${entry.name} mismatch in ${locale}: materialized=${materializedSummary} legacy=${legacySummary}`,
        );
        if (entry.expectNull) {
          assert.strictEqual(materializedSummary, null);
        } else {
          assert.ok(materializedSummary && materializedSummary.length > 0, `${entry.name} non-empty in ${locale}`);
        }
        assert.deepStrictEqual(
          taskProductBadgeMeta(entry.materializedTask),
          taskProductBadgeMeta(entry.legacyTask),
          `badge parity mismatch for ${entry.name} in ${locale}`,
        );
        assert.strictEqual(
          isSentinel1BurstTask(entry.materializedTask),
          isSentinel1BurstTask(entry.legacyTask),
          `burst parity mismatch for ${entry.name} in ${locale}`,
        );
        assert.deepStrictEqual(
          nisarTaskHierarchyMeta(entry.materializedTask),
          nisarTaskHierarchyMeta(entry.legacyTask),
          `nisar hierarchy parity mismatch for ${entry.name} in ${locale}`,
        );
      }
    }
  } finally {
    setCurrentLocale("zh-CN");
  }
});

test("parseTaskCardSummaryV1 validates valid payloads and rejects invalid schema versions", () => {
  assert.strictEqual(parseTaskCardSummaryV1(null), null);
  assert.strictEqual(parseTaskCardSummaryV1(undefined), null);
  const valid = emptyCardSummary({ single_scene_name: "S1A_IW_SLC__1SDV" });
  assert.deepStrictEqual(parseTaskCardSummaryV1(valid), valid);
  assert.strictEqual(parseTaskCardSummaryV1({ ...valid, schema_version: 2 }), undefined);
  assert.strictEqual(parseTaskCardSummaryV1({ ...valid, unexpected: true }), undefined);
  // Pre-fix legacy burst summary JSON omitting burst_logical_count/burst_completed_count must still parse cleanly
  const legacyBurstParsed = parseTaskCardSummaryV1({ schema_version: 1, is_burst_task: true });
  assert.ok(legacyBurstParsed);
  assert.strictEqual(legacyBurstParsed?.is_burst_task, true);
  assert.strictEqual(legacyBurstParsed?.burst_logical_count, null);
  assert.strictEqual(legacyBurstParsed?.burst_completed_count, null);
  assert.strictEqual(parseTaskCardSummaryV1({ ...valid, burst_logical_count: -1 }), undefined);
  assert.strictEqual(parseTaskCardSummaryV1({ ...valid, burst_completed_count: 1.5 }), undefined);
});

test("parseTaskCardSummaryV1 measures string lengths by Unicode code points (accepts 130+ supplementary chars)", () => {
  const single130 = "𐐷".repeat(130); // 130 code points, 260 UTF-16 code units
  const single256 = "𐐷".repeat(256); // 256 code points, 512 UTF-16 code units
  const single257 = "𐐷".repeat(257); // > 256 code points -> must reject
  const datum64 = "𐐷".repeat(64);
  const datum65 = "𐐷".repeat(65);
  const val96 = "𐐷".repeat(96);
  const val97 = "𐐷".repeat(97);
  const frame32 = "𐐷".repeat(32);
  const frame33 = "𐐷".repeat(33);

  const valid = emptyCardSummary({
    single_scene_name: single130,
    dem_vertical_datum: datum64,
    sar_modes: vlist([val96]),
    stitch_outcome: {
      mode: "l2_mosaic",
      status: "stitched",
      has_canonical_output: true,
      constituent_frames: [frame32],
      frame_span: datum64,
      frame_count: 1,
      scene_count: 2,
    },
  });
  assert.deepStrictEqual(parseTaskCardSummaryV1(valid), valid);
  assert.deepStrictEqual(
    parseTaskCardSummaryV1(emptyCardSummary({ single_scene_name: single256 })),
    emptyCardSummary({ single_scene_name: single256 }),
  );

  assert.strictEqual(parseTaskCardSummaryV1(emptyCardSummary({ single_scene_name: single257 })), undefined);
  assert.strictEqual(parseTaskCardSummaryV1(emptyCardSummary({ dem_vertical_datum: datum65 })), undefined);
  assert.strictEqual(parseTaskCardSummaryV1(emptyCardSummary({ sar_modes: vlist([val97]) })), undefined);
  assert.strictEqual(
    parseTaskCardSummaryV1(
      emptyCardSummary({
        stitch_outcome: {
          mode: "l2_mosaic",
          status: "stitched",
          has_canonical_output: true,
          constituent_frames: [frame33],
          frame_span: null,
          frame_count: null,
          scene_count: null,
        },
      }),
    ),
    undefined,
  );
});

test("taskStitchMeta and taskMultiframeSynthesisSummary preserve card_summary stitch_outcome when plain items load and detect nisar_rslc_concat_adjacent_frames", () => {
  const taskWithEventOnlyStitch = {
    dataset: "NISAR",
    source_provider_id: "asf.nisar",
    card_summary: emptyCardSummary({
      stitch_outcome: {
        mode: "l2_mosaic",
        status: "stitched",
        has_canonical_output: false,
        constituent_frames: ["001", "002"],
        frame_span: "F001-002",
        frame_count: 2,
        scene_count: 2,
      },
    }),
  };
  const plainItems = [
    { display_name: "raw_scene_1.h5", metadata: { dataset: "NISAR" } },
    { display_name: "raw_scene_2.h5", metadata: { dataset: "NISAR" } },
  ];
  const synth = taskMultiframeSynthesisSummary(taskWithEventOnlyStitch, plainItems, []);
  assert.strictEqual(synth.hasAnyCompleted, true);
  assert.strictEqual(synth.completedMode, "l2_mosaic");
  const meta = taskStitchMeta(taskWithEventOnlyStitch, plainItems, []);
  assert.deepStrictEqual(meta, {
    mode: "l2_mosaic",
    constituentFrames: ["001", "002"],
    frameSpan: "F001-002",
    frameCount: 2,
    sceneCount: 2,
  });

  const externalConcatMeta = taskStitchMeta(
    {
      dataset: "nisar_hdf5_subset",
      items: [
        {
          metadata: {
            dataset: "nisar_hdf5_subset",
            nisar_rslc_concat_adjacent_frames: true,
          },
        },
      ],
    },
    null,
    null,
  );
  assert.strictEqual(externalConcatMeta?.mode, "rslc_concat");
});
