/**
 * Deck.gl Overlay Bridge for MapLayerReconciler & UnifiedMapLibreRenderer.
 *
 * Isolates `renderKind: "deck_layer"` (legacy registry) and
 * `renderKind: "deck_overlay"` (unified store) records (e.g., InSAR PS/DS
 * point clouds or WebGL vector overlays) from MapLibre's native source/layer
 * diff while anchoring them at `eostage-anchor-deck-top`.
 */

import type { MapLayerRecord } from "../mapLayers/types.ts";
import type { UnifiedMapLayer } from "../mapLayers/unifiedTypes.ts";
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

function buildDescriptor(params: {
  id: string;
  deckLayerId: string;
  deckLayerType: string;
  visible: boolean;
  opacity: number;
  deckProps: Record<string, unknown>;
}): DeckOverlayDescriptor {
  const opacity = Math.max(0, Math.min(1, params.opacity));
  return {
    id: params.id,
    deckLayerId: params.deckLayerId,
    deckLayerType: params.deckLayerType,
    visible: params.visible,
    opacity,
    beforeId: ANCHOR_DECK_TOP,
    props: {
      ...params.deckProps,
      id: params.deckLayerId,
      visible: params.visible,
      opacity,
      beforeId: ANCHOR_DECK_TOP,
    },
  };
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

  reconcile(deckRecordsBottomUp: readonly MapLayerRecord[]): DeckOverlayDescriptor[] {
    const descriptors: DeckOverlayDescriptor[] = [];
    for (const record of deckRecordsBottomUp) {
      if (record.renderSpec.renderKind !== "deck_layer") continue;
      descriptors.push(
        buildDescriptor({
          id: record.id,
          deckLayerId: record.renderSpec.deckLayerId,
          deckLayerType: record.renderSpec.deckLayerType,
          visible: record.visible,
          opacity: record.opacity,
          deckProps: record.renderSpec.deckProps,
        }),
      );
    }
    this.lastDescriptors = descriptors;
    this.sink?.setLayers(descriptors);
    return descriptors;
  }

  /**
   * Reconciles `UnifiedMapLayer` entries whose `renderKind === "deck_overlay"`,
   * preserving bottom-to-top order under `eostage-anchor-deck-top`.
   */
  reconcileUnified(deckLayersBottomUp: readonly UnifiedMapLayer[]): DeckOverlayDescriptor[] {
    const descriptors: DeckOverlayDescriptor[] = [];
    for (const layer of deckLayersBottomUp) {
      if (layer.renderKind !== "deck_overlay" || layer.payload.renderKind !== "deck_overlay") {
        continue;
      }
      descriptors.push(
        buildDescriptor({
          id: layer.id,
          deckLayerId: layer.payload.deckLayerId,
          deckLayerType: layer.payload.deckLayerType,
          visible: layer.style.visible,
          opacity: layer.style.opacity,
          deckProps: layer.payload.deckProps,
        }),
      );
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
