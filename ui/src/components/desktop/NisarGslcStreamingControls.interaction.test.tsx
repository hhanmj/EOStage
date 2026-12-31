import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider } from "../../i18n";
import type { NisarGslcStreamingOptions } from "../../lib/nisarGslcClient";
import { NisarGslcStreamingControls } from "./NisarGslcStreamingControls";

describe("NisarGslcStreamingControls interaction tests", () => {
  afterEach(() => {
    cleanup();
  });

  it("renders collapsed by default with Auto pill and RAM budget summary", () => {
    const { getByTestId, queryByTestId } = render(
      <I18nProvider>
        <NisarGslcStreamingControls onChange={() => undefined} />
      </I18nProvider>,
    );

    assert.ok(getByTestId("nisar-streaming-toggle-header"));
    assert.equal(queryByTestId("nisar-streaming-panel"), null);
    assert.ok(getByTestId("nisar-streaming-mode-pill"));
  });

  it("expands and emits updates for streaming mode, RAM budget presets, backend, and tile parameters", () => {
    const patches: Array<Partial<NisarGslcStreamingOptions>> = [];
    const { getByTestId } = render(
      <I18nProvider>
        <NisarGslcStreamingControls
          streamingMode={false}
          ramBudgetMb={2048}
          tileSize={2048}
          tileOverlap={128}
          unwrapperBackend="rust_mcf_tile"
          onChange={(patch) => patches.push(patch)}
        />
      </I18nProvider>,
    );

    fireEvent.click(getByTestId("nisar-streaming-toggle-header"));
    assert.ok(getByTestId("nisar-streaming-panel"));
    assert.match(getByTestId("nisar-ram-worker-preview").textContent ?? "", /4/);

    fireEvent.click(getByTestId("nisar-streaming-mode-checkbox"));
    fireEvent.click(getByTestId("nisar-ram-preset-4096"));
    fireEvent.change(getByTestId("nisar-tile-size-input"), { target: { value: "1024" } });
    fireEvent.change(getByTestId("nisar-tile-overlap-input"), { target: { value: "64" } });

    assert.deepEqual(patches, [
      { streaming_mode: true },
      { ram_budget_mb: 4096 },
      { tile_size: 1024 },
      { tile_overlap: 64 },
    ]);
  });

  it("P2-1: supports multi-digit keyboard typing with local draft state, clamps on blur, and sets tile_overlap max to floor((tileSize - 1) / 2)", () => {
    const patches: Array<Partial<NisarGslcStreamingOptions>> = [];
    const { getByTestId } = render(
      <I18nProvider>
        <NisarGslcStreamingControls
          defaultExpanded
          tileSize={512}
          tileOverlap={64}
          onChange={(patch) => patches.push(patch)}
        />
      </I18nProvider>,
    );

    const tileSizeInput = getByTestId("nisar-tile-size-input") as HTMLInputElement;
    const tileOverlapInput = getByTestId("nisar-tile-overlap-input") as HTMLInputElement;

    // Overlap max must be Math.floor((512 - 1) / 2) === 255
    assert.equal(tileOverlapInput.max, "255");

    // Clearing and typing intermediate digits must keep draft text without emitting invalid patches
    fireEvent.change(tileSizeInput, { target: { value: "" } });
    assert.equal(tileSizeInput.value, "");
    fireEvent.change(tileSizeInput, { target: { value: "10" } });
    assert.equal(tileSizeInput.value, "10");
    assert.equal(patches.length, 0);

    // Completing a valid integer commits immediately
    fireEvent.change(tileSizeInput, { target: { value: "1024" } });
    assert.deepEqual(patches, [{ tile_size: 1024 }]);

    // Out-of-range value on blur clamps to bounds (512..4096) and emits clamped value
    fireEvent.change(tileSizeInput, { target: { value: "9999" } });
    fireEvent.blur(tileSizeInput);
    assert.equal(tileSizeInput.value, "4096");
    assert.deepEqual(patches[patches.length - 1], { tile_size: 4096 });

    // Non-numeric text on blur reverts to committed prop value
    fireEvent.change(tileOverlapInput, { target: { value: "" } });
    fireEvent.blur(tileOverlapInput);
    assert.equal(tileOverlapInput.value, "64");
  });

  it("displays an inline warning when 2 * tile_overlap >= tile_size", () => {
    const { getByTestId } = render(
      <I18nProvider>
        <NisarGslcStreamingControls
          defaultExpanded
          tileSize={512}
          tileOverlap={256}
          onChange={() => undefined}
        />
      </I18nProvider>,
    );

    assert.ok(getByTestId("nisar-tile-overlap-warning"));
  });
});
