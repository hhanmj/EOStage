import assert from "node:assert/strict";
import test from "node:test";
import type { DesktopNisarRemoteSubsetCapability } from "./desktopShellBridge.ts";
import type { SarProduct } from "./generated/v3-contracts.ts";
import type { SceneRow } from "../shell/api/types.ts";
import {
  BHOONIDHI_COLLECTION_ID,
  BHOONIDHI_LOGICAL_DATASET,
  BHOONIDHI_PROFILE_ID,
  BHOONIDHI_PROVIDER_ID,
} from "./bhoonidhiSsarCatalog.ts";
import {
  availableNisarSubsetSelectionsForSceneRows,
  availableNisarSubsetSelectionsForScenes,
  commonNisarSubsetSelectionsForSceneRows,
  commonNisarSubsetSelectionsForScenes,
} from "./nisarSubset.ts";

const capability: DesktopNisarRemoteSubsetCapability = {
  feature_id: "nisar_remote_subset_v1",
  visible: true,
  enabled: true,
  implementation_scope: "live_range_writer_store_v1",
  offline_verified: true,
  live_verified: true,
  production_enabled: true,
  default_enabled: false,
  output_authority: "client_derived",
  supported_product_type: "RSLC",
  supported_specification_versions: ["1.5.0"],
  supported_frequencies: ["A", "B"],
  supported_polarizations: { A: ["HH", "HV"], B: ["HH"] },
  reason_code: null,
};

function product(frequencyB: string | null): SarProduct {
  return {
    product_key: "scene",
    product_id: "scene",
    scene_id: "scene",
    provider: "asf.nasa.earthdata",
    dataset: "sar.nisar.l.rslc.provisional.v1",
    platform: "NISAR",
    instrument: "L-SAR",
    processing_level: "RSLC",
    product_family: "NISAR",
    beam_mode: null,
    beam_swath: null,
    polarization: null,
    flight_direction: null,
    look_direction: null,
    relative_orbit: null,
    absolute_orbit: null,
    frame: null,
    asf_frame: null,
    path: null,
    acquisition_start: null,
    acquisition_stop: null,
    footprint_geojson: null,
    footprint_bbox: null,
    download_url: null,
    file_name: null,
    file_size_remote: null,
    checksum: null,
    local_path: null,
    native_metadata: {
      frequency_a_polarization: "HH+HV",
      ...(frequencyB ? { frequency_b_polarization: frequencyB } : {}),
    },
    burst: null,
  };
}

test("NISAR common subset selections keep only polarizations advertised by every scene", () => {
  assert.deepEqual(
    commonNisarSubsetSelectionsForScenes(capability, [
      { ...product(null), native_metadata: { frequency_a_polarization: "HH" } },
      { ...product("HH"), native_metadata: { frequency_a_polarization: "HH+HV", frequency_b_polarization: "HH" } },
    ]),
    [{ frequency: "A", polarizations: ["HH"] }],
  );
});

test("NISAR subset selections union frequencies across every selected scene", () => {
  assert.deepEqual(
    availableNisarSubsetSelectionsForScenes(capability, [
      product(null),
      product("HH"),
    ]),
    [
      { frequency: "A", polarizations: ["HH", "HV"] },
      { frequency: "B", polarizations: ["HH"] },
    ],
  );
});

test("Bhoonidhi S-Band SceneRow with isro.nrsc.bhoonidhi and prefixed product_id derives S-Band polarizations", () => {
  const rawProductId =
    "NISAR_S1_PR_RSLC_029_077_D_086_2500_CRNA_A_20260830T132132_20260830T132141_P00500_N_P_I_001";
  const prefixedKey =
    `PROVIDER::${BHOONIDHI_PROVIDER_ID}::COLLECTION::${BHOONIDHI_COLLECTION_ID}::ITEM::${rawProductId}`;
  const scene: SceneRow = {
    scene_id: rawProductId,
    product_key: prefixedKey,
    product_id: prefixedKey,
    provider: BHOONIDHI_PROVIDER_ID,
    dataset: BHOONIDHI_LOGICAL_DATASET,
    instrument: "SSAR",
    processing_level: "RSLC",
    platform: "NISAR",
    product_type: "RSLC",
    beam_mode: "W",
    polarization: "CP",
    acquisition_datetime: "2026-08-30T13:21:32Z",
    absolute_orbit: 5712,
    relative_orbit: 77,
    path: 77,
    frame: 86,
    orbit_direction: "DESCENDING",
    has_url: true,
    native_metadata: {
      logical_dataset: BHOONIDHI_LOGICAL_DATASET,
      native_collection_id: BHOONIDHI_COLLECTION_ID,
      collection_profile_id: BHOONIDHI_PROFILE_ID,
      properties: {
        Platform: "NISAR",
        Instrument: "SSAR",
        Mode: "W",
        mode: "W",
        Polarization: "CP",
        polarization: "CP",
        provider_collection: BHOONIDHI_COLLECTION_ID,
        collection_profile_id: BHOONIDHI_PROFILE_ID,
      },
    },
  };
  assert.deepEqual(
    availableNisarSubsetSelectionsForSceneRows(capability, [scene]),
    [{ frequency: "A", polarizations: ["RH", "RV"] }],
  );
  assert.deepEqual(
    commonNisarSubsetSelectionsForSceneRows(capability, [scene]),
    [{ frequency: "A", polarizations: ["RH", "RV"] }],
  );
});
