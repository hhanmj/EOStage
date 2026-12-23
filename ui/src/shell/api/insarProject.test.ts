import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  INSAR_PROJECT_SCHEMA_VERSION,
  computePipelineNodeStaleSet,
  type InsarSopRecipe,
  type StageQcReport,
} from "./insarProject.ts";

const SOP_03_FIXTURE: InsarSopRecipe = {
  recipe_id: "sop_03_hyp3_mintpy_sbas",
  label_key: "panels.insarSop.sop03Label",
  description_key: "panels.insarSop.sop03Desc",
  default_l2_engine: "hyp3_cloud",
  engine_support_state: "executable",
  allowed_l2_engines: [
    {
      engine: "hyp3_cloud",
      support_state: "executable",
      label_key: "panels.insarSop.engineHyp3Cloud",
    },
  ],
  nodes: [
    {
      node_id: "l1_scene_pairing",
      layer: "L1",
      order: 10,
      label_key: "panels.insarPipeline.nodeScenePairing",
      locked_params: [],
      default_params: {},
      upstream_node_ids: [],
      affected_param_keys: [],
    },
    {
      node_id: "load_data",
      layer: "L3",
      order: 40,
      label_key: "panels.hyp3.pipelineStepLoadData",
      locked_params: ["input_format"],
      default_params: { input_format: "hyp3_geotiff" },
      upstream_node_ids: ["l1_scene_pairing"],
      affected_param_keys: [],
    },
    {
      node_id: "modify_network",
      layer: "L3",
      order: 50,
      label_key: "panels.hyp3.pipelineStepModifyNetwork",
      locked_params: [],
      default_params: {
        network_coherence_based: true,
        network_min_coherence: 0.45,
        network_keep_min_span_tree: true,
      },
      upstream_node_ids: ["load_data"],
      affected_param_keys: [
        "network_coherence_based",
        "network_min_coherence",
        "network_keep_min_span_tree",
      ],
    },
    {
      node_id: "reference_point",
      layer: "L3",
      order: 60,
      label_key: "panels.hyp3.pipelineStepReferencePoint",
      locked_params: [],
      default_params: { reference_lalo: "" },
      upstream_node_ids: ["modify_network"],
      affected_param_keys: ["reference_lalo"],
    },
    {
      node_id: "correct_troposphere",
      layer: "L3",
      order: 90,
      label_key: "panels.hyp3.pipelineStepCorrectTroposphere",
      locked_params: [],
      default_params: { tropo_method: "no" },
      upstream_node_ids: ["reference_point"],
      affected_param_keys: ["tropo_method"],
    },
    {
      node_id: "post_process",
      layer: "L3",
      order: 100,
      label_key: "panels.hyp3.pipelineStepPostProcess",
      locked_params: ["mode_quality_contract_version"],
      default_params: { mode_quality_contract_version: 2 },
      upstream_node_ids: ["correct_troposphere"],
      affected_param_keys: [],
    },
  ],
};

describe("insarProject API helpers", () => {
  it("exports schema version 1", () => {
    assert.equal(INSAR_PROJECT_SCHEMA_VERSION, 1);
  });

  it("returns empty stale set when overrides match recipe defaults", () => {
    const stale = computePipelineNodeStaleSet(SOP_03_FIXTURE, {
      network_min_coherence: 0.45,
      tropo_method: " no ",
    });
    assert.equal(stale.size, 0);
  });

  it("propagates override staleness strictly downstream from the edited node", () => {
    const stale = computePipelineNodeStaleSet(SOP_03_FIXTURE, {
      network_min_coherence: 0.6,
    });
    assert.equal(stale.has("l1_scene_pairing"), false);
    assert.equal(stale.has("load_data"), false);
    assert.equal(stale.has("modify_network"), true);
    assert.equal(stale.has("reference_point"), true);
    assert.equal(stale.has("correct_troposphere"), true);
    assert.equal(stale.has("post_process"), true);
  });

  it("seeds stale propagation from backend StageQcReport flags", () => {
    const reports: StageQcReport[] = [
      {
        node_id: "reference_point",
        layer: "L3",
        status: "pending",
        stale_due_to_override: true,
        metrics: {},
        warnings: ["stale"],
        blocking_error: null,
        evidence_paths: [],
        duration_ms: null,
        fingerprint: null,
      },
    ];
    const stale = computePipelineNodeStaleSet(SOP_03_FIXTURE, {}, reports);
    assert.equal(stale.has("modify_network"), false);
    assert.equal(stale.has("reference_point"), true);
    assert.equal(stale.has("correct_troposphere"), true);
    assert.equal(stale.has("post_process"), true);
  });

  it("trusts backend stale_due_to_override=false even when non-default overrides exist", () => {
    const reports: StageQcReport[] = SOP_03_FIXTURE.nodes.map((node) => ({
      node_id: node.node_id,
      layer: node.layer,
      status: "pass",
      stale_due_to_override: false,
      metrics: {},
      warnings: [],
      blocking_error: null,
      evidence_paths: [],
      duration_ms: 1000,
      fingerprint: "deadbeef",
    }));
    const stale = computePipelineNodeStaleSet(
      SOP_03_FIXTURE,
      { network_min_coherence: 0.65, tropo_method: "pyaps" },
      reports,
    );
    assert.equal(stale.size, 0);
  });
});
