/**
 * Deck.gl Overlay Bridge for MapLayerReconciler.
 *
 * Isolates `renderKind: "deck_layer"` records (e.g., InSAR PS/DS point clouds
 * or WebGL vector overlays) from MapLibre's native source/layer diff while
 * anchoring them at `eostage-anchor-deck-top`.
 */

import type { MapLayerRecord } from "../mapLayers/types.ts";
import { ANCHOR_DECK_TOP, type MapLayerAnchorId } from "./mapLayerAnchors.ts";

export interface DeckOverlayDescriptor {
  id: string;
  deckLayerId: string;
  deckLayerType: string;
  visible: boolean;
  opacity: number;
  beforeId: MapLayerAnchorId;
  props: Record<string, unknown>;
}

export interface DeckOverlaySink {
  setLayers(layers: DeckOverlayDescriptor[]): void;
  clear?(): void;
}

export class DeckOverlayBridge {
  private sink: DeckOverlaySink | null;
  private lastDescriptors: DeckOverlayDescriptor[] = [];

  constructor(sink?: DeckOverlaySink | null) {
    this.sink = sink ?? null;
  }

  setSink(sink: DeckOverlaySink | null): void {
    this.sink = sink;
    if (this.sink && this.lastDescriptors.length > 0) {
      this.sink.setLayers(this.lastDescriptors);
    }
  }

  reconcile(deckRecordsBottomUp: MapLayerRecord[]): DeckOverlayDescriptor[] {
    const descriptors: DeckOverlayDescriptor[] = [];
    for (const record of deckRecordsBottomUp) {
      if (record.renderSpec.renderKind !== "deck_layer") continue;
      descriptors.push({
        id: record.id,
        deckLayerId: record.renderSpec.deckLayerId,
        deckLayerType: record.renderSpec.deckLayerType,
        visible: record.visible,
        opacity: record.opacity,
        beforeId: ANCHOR_DECK_TOP,
        props: {
          ...record.renderSpec.deckProps,
          id: record.renderSpec.deckLayerId,
          visible: record.visible,
          opacity: record.opacity,
          beforeId: ANCHOR_DECK_TOP,
        },
      });
    }
    this.lastDescriptors = descriptors;
    this.sink?.setLayers(descriptors);
    return descriptors;
  }

  reset(): void {
    this.lastDescriptors = [];
    if (this.sink?.clear) {
      this.sink.clear();
    } else {
      this.sink?.setLayers([]);
    }
  }

  getDescriptors(): DeckOverlayDescriptor[] {
    return this.lastDescriptors;
  }
}
