import type {
  DesktopEffectiveCapabilityState,
  DesktopNisarRemoteSubsetCapability,
} from "./desktopShellBridge.ts";
import type { SarProduct } from "./generated/v3-contracts.ts";
import type { SceneRow } from "@/shell/api/types";
import {
  BHOONIDHI_PROVIDER_ID,
  bhoonidhiSsarSubsetSelection,
  isBhoonidhiSsarCatalogProduct,
} from "./bhoonidhiSsarCatalog.ts";

export type NisarDeliveryMethod = "complete_product" | "remote_derived_subset";
export type NisarSubsetSelection = { frequency: "A" | "B"; polarizations: string[] };

export function isNisarRslcProduct(product: SarProduct | null | undefined): boolean {
  return Boolean(
    product
      && product.processing_level === "RSLC"
      && (
        product.dataset === "sar.nisar.l.rslc.provisional.v1"
        || product.dataset === "sar.nisar.l.rslc.validated.v1"
        || isBhoonidhiSsarCatalogProduct(product)
      ),
  );
}

function metadataText(metadata: Record<string, unknown>, key: string): string | null {
  const direct = metadata[key];
  if (typeof direct === "string") return direct;
  const properties = metadata.properties;
  if (typeof properties !== "object" || properties === null || Array.isArray(properties)) return null;
  const nested = (properties as Record<string, unknown>)[key];
  return typeof nested === "string" ? nested : null;
}

function metadataPolarizations(metadata: Record<string, unknown>, frequency: "A" | "B"): string[] {
  const label = metadataText(
    metadata,
    frequency === "A" ? "frequency_a_polarization" : "frequency_b_polarization",
  );
  if (!label) return [];
  return label.split("+").map((item) => item.trim()).filter(Boolean);
}

function selectionsFromMetadata(
  capability: DesktopNisarRemoteSubsetCapability | null,
  metadata: Record<string, unknown>,
): NisarSubsetSelection[] {
  if (!capability?.visible) return [];
  const selections: NisarSubsetSelection[] = [];
  for (const frequency of capability.supported_frequencies) {
    if (frequency !== "A" && frequency !== "B") continue;
    const providerValues = new Set(metadataPolarizations(metadata, frequency));
    const polarizations = [...new Set((capability.supported_polarizations[frequency] ?? [])
      .map((value) => value.trim())
      .filter((value) => value && providerValues.has(value)))]
      .sort((left, right) => left.localeCompare(right));
    if (polarizations.length > 0) selections.push({ frequency, polarizations });
  }
  return selections;
}

function unionSelections(
  selections: readonly NisarSubsetSelection[][],
): NisarSubsetSelection[] {
  const byFrequency = new Map<"A" | "B", Set<string>>();
  for (const group of selections) {
    for (const selection of group) {
      const polarizations = byFrequency.get(selection.frequency) ?? new Set<string>();
      for (const polarization of selection.polarizations) polarizations.add(polarization);
      byFrequency.set(selection.frequency, polarizations);
    }
  }
  return (["A", "B"] as const)
    .filter((frequency) => byFrequency.has(frequency))
    .map((frequency) => ({
      frequency,
      polarizations: [...byFrequency.get(frequency)!].sort((left, right) => left.localeCompare(right)),
    }));
}

export function availableNisarSubsetSelections(
  capability: DesktopNisarRemoteSubsetCapability | null,
  product: SarProduct | null | undefined,
): NisarSubsetSelection[] {
  if (!capability?.visible || !isNisarRslcProduct(product)) return [];
  const sBandSelection = bhoonidhiSsarSubsetSelection(product);
  if (sBandSelection) return [sBandSelection];
  return selectionsFromMetadata(capability, product!.native_metadata);
}

export function availableNisarSubsetSelectionsForScenes(
  capability: DesktopNisarRemoteSubsetCapability | null,
  products: readonly (SarProduct | null | undefined)[],
): NisarSubsetSelection[] {
  return unionSelections(
    products.map((product) => availableNisarSubsetSelections(capability, product)),
  );
}

function stripProviderItemPrefix(raw: string | null | undefined): string | null {
  const trimmed = raw?.trim();
  if (!trimmed) return null;
  const marker = "::ITEM::";
  const idx = trimmed.lastIndexOf(marker);
  return idx >= 0 ? trimmed.slice(idx + marker.length).trim() || null : trimmed;
}

function selectionsForSceneRow(
  capability: DesktopNisarRemoteSubsetCapability | null,
  scene: SceneRow,
): NisarSubsetSelection[] {
  const metadata = (scene.native_metadata ?? {}) as Record<string, unknown>;
  const rawProvider = scene.provider ?? metadataText(metadata, "provider_id") ?? "";
  if ((rawProvider === BHOONIDHI_PROVIDER_ID || rawProvider === "bhoonidhi") && capability?.visible) {
    const rawProductId =
      metadataText(metadata, "provider_product_id")
      ?? stripProviderItemPrefix(scene.product_id)
      ?? stripProviderItemPrefix(scene.product_key)
      ?? stripProviderItemPrefix(scene.scene_id)
      ?? "";
    const ssar = bhoonidhiSsarSubsetSelection({
      provider: BHOONIDHI_PROVIDER_ID,
      dataset: scene.dataset ?? metadataText(metadata, "dataset") ?? "",
      platform: scene.platform || "NISAR",
      instrument: scene.instrument ?? "SSAR",
      processing_level: scene.processing_level ?? scene.product_type ?? "RSLC",
      provider_product_id: rawProductId,
      product_id: rawProductId,
      native_metadata: metadata,
    } as SarProduct);
    if (ssar) return [ssar];
  }
  const level = metadataText(metadata, "product_level")
    || metadataText(metadata, "product_type")
    || scene.product_type;
  return level.toUpperCase().includes("RSLC")
    ? selectionsFromMetadata(capability, metadata)
    : [];
}

export function availableNisarSubsetSelectionsForSceneRows(
  capability: DesktopNisarRemoteSubsetCapability | null,
  scenes: readonly SceneRow[],
): NisarSubsetSelection[] {
  return unionSelections(
    scenes.map((scene) => selectionsForSceneRow(capability, scene)),
  );
}

function intersectSelections(
    groups: readonly NisarSubsetSelection[][],
): NisarSubsetSelection[] {
    if (groups.length === 0) return [];
  const byFrequency = new Map<"A" | "B", Set<string>>(
    groups[0].map((selection) => [selection.frequency, new Set(selection.polarizations)]),
  );
  for (const group of groups.slice(1)) {
    for (const [frequency, common] of byFrequency) {
      const advertised = new Set(
        group.find((selection) => selection.frequency === frequency)?.polarizations ?? [],
      );
      for (const polarization of common) {
        if (!advertised.has(polarization)) common.delete(polarization);
      }
    }
  }
  return (["A", "B"] as const)
    .filter((frequency) => (byFrequency.get(frequency)?.size ?? 0) > 0)
    .map((frequency) => ({
      frequency,
      polarizations: [...byFrequency.get(frequency)!].sort((left, right) => left.localeCompare(right)),
    }));
}

export function commonNisarSubsetSelectionsForScenes(
  capability: DesktopNisarRemoteSubsetCapability | null,
  products: readonly (SarProduct | null | undefined)[],
): NisarSubsetSelection[] {
  return intersectSelections(
    products.map((product) => availableNisarSubsetSelections(capability, product)),
  );
}

export function commonNisarSubsetSelectionsForSceneRows(
  capability: DesktopNisarRemoteSubsetCapability | null,
  scenes: readonly SceneRow[],
): NisarSubsetSelection[] {
  return intersectSelections(
    scenes.map((scene) => selectionsForSceneRow(capability, scene)),
  );
}

export function canExecuteNisarSubset(
  capability: DesktopNisarRemoteSubsetCapability | null,
  selection: NisarSubsetSelection | null,
  available: readonly NisarSubsetSelection[],
  effectiveState: DesktopEffectiveCapabilityState | null = null,
): boolean {
  return Boolean(
    capability?.visible &&
      (effectiveState === null ? capability.enabled : effectiveState === "executable") &&
      selection &&
      selection.polarizations.length > 0 &&
      available.some((item) => {
        if (item.frequency !== selection.frequency) return false;
        const allowed = new Set(item.polarizations);
        const chosen = [...new Set(selection.polarizations)];
        return chosen.length > 0 && chosen.every((value) => allowed.has(value));
      }),
  );
}
