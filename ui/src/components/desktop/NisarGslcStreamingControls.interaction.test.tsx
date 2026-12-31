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
