import test from "node:test";
import assert from "node:assert/strict";
import { restoreConditionsFromBatchQuery } from "./manualConditionsLogic.ts";

test("restoreConditionsFromBatchQuery reads an SLC Burst swath back into beamModes", () => {
  assert.deepEqual(restoreConditionsFromBatchQuery(null), {
    polarizations: [],
    beamModes: [],
    lookDirection: null,
    burstStrategy: null,
  });

  const fromFilters = restoreConditionsFromBatchQuery({
    polarizations: ["VV"],
    filters: { burst: { subswath: "IW2" } },
  });
  assert.deepEqual(fromFilters.polarizations, ["VV"]);
  assert.deepEqual(fromFilters.beamModes, ["IW2"]);

  const fromBurst = restoreConditionsFromBatchQuery({
    burst: { subswath: "IW3", asset_policy: "primary_only" },
  });
  assert.deepEqual(fromBurst.beamModes, ["IW3"]);
  assert.equal(fromBurst.burstStrategy, "primary");

  // Explicit beam modes still win over a swath alias.
  const explicit = restoreConditionsFromBatchQuery({
    filters: { beam_modes: ["IW", "EW"], burst: { subswath: "IW2" } },
  });
  assert.deepEqual(explicit.beamModes, ["IW", "EW"]);
});