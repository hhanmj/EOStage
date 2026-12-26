/**
 * DatasetComparisonDrawer.tsx
 * Side-by-side comparison drawer for 2–4 candidate data sources inside DataSourceCatalogModal.
 */

import React from "react";
import { X, ArrowLeft, ChevronRight } from "lucide-react";
import { useI18n } from "@/i18n";
import type { CatalogItem } from "@/lib/dataSourceCatalogLogic";
import {
  formatVerticalDatumBadge,
  getSourceScientificProfile,
  type CatalogSensorFamily,
} from "@/lib/dataSourceCatalogFacets";

export interface DatasetComparisonDrawerProps {
  items: CatalogItem[];
  onClose: () => void;
  onRemoveItem: (resourceId: string) => void;
  onSelectSource: (item: CatalogItem) => void;
}

export function DatasetComparisonDrawer({
  items,
  onClose,
  onRemoveItem,
  onSelectSource,
}: DatasetComparisonDrawerProps) {
  const { t, locale } = useI18n();

  const sensorFamilyLabel = (family: Exclude<CatalogSensorFamily, "all">): string => {
    switch (family) {
      case "sar":
        return t("panels.catalogModal.facetSensorSar");
      case "optical":
        return t("panels.catalogModal.facetSensorOptical");
      case "dem_altimetry":
        return t("panels.catalogModal.facetSensorDemAltimetry");
      case "atmospheric_climate":
        return t("panels.catalogModal.facetSensorAtmoClimate");
      case "geodesy_vector":
        return t("panels.catalogModal.facetSensorGeodesyVector");
    }
  };

  const profiles = items.map((item) => ({
    item,
    profile: getSourceScientificProfile(item),
  }));

  const rows: Array<{
    key: string;
    label: string;
    render: (entry: { item: CatalogItem; profile: ReturnType<typeof getSourceScientificProfile> }) => React.ReactNode;
  }> = [
    {
      key: "sensor",
      label: t("panels.catalogModal.compareRowSensor"),
      render: ({ item, profile }) => (
        <span>
          {sensorFamilyLabel(profile.sensorFamily)}
          {item.band ? ` · ${item.band}` : ""}
        </span>
      ),
    },
    {
      key: "resolution",
      label: t("panels.catalogModal.compareRowResolution"),
      render: ({ profile }) => <span>{profile.resolutionLabel[locale]}</span>,
    },
    {
      key: "temporal",
      label: t("panels.catalogModal.compareRowTemporal"),
      render: ({ item }) => (
        <span>{item.timeRange || t("panels.catalogModal.compareNotApplicable")}</span>
      ),
    },
    {
      key: "datum",
      label: t("panels.catalogModal.compareRowDatum"),
      render: ({ profile }) =>
        profile.verticalDatum ? (
          <span className="inline-flex px-1.5 py-0.5 rounded border border-sp-line bg-sp-surface-muted font-medium text-sp-text">
            {formatVerticalDatumBadge(profile.verticalDatum, locale)}
          </span>
        ) : (
          <span className="text-sp-text-muted">
            {t("panels.catalogModal.compareNotApplicable")}
          </span>
        ),
    },
    {
      key: "auth",
      label: t("panels.catalogModal.compareRowAuth"),
      render: ({ item }) => <span>{item.accountText}</span>,
    },
    {
      key: "subsetting",
      label: t("panels.catalogModal.compareRowSubsetting"),
      render: ({ item }) => (
        <span>
          {item.supportsOnlineCropping
            ? t("panels.catalogModal.compareSupported")
            : t("panels.catalogModal.compareUnsupported")}
        </span>
      ),
    },
    {
      key: "license",
      label: t("panels.catalogModal.compareRowLicense"),
      render: ({ profile }) => <span>{profile.licenseLabel[locale]}</span>,
    },
  ];

  return (
    <div
      data-testid="catalog-comparison-drawer"
      className="flex-1 min-w-0 flex flex-col bg-sp-surface overflow-hidden"
    >
      <div className="shrink-0 h-11 px-4 border-b border-sp-line bg-sp-surface-muted/70 flex items-center justify-between gap-3">
        <div className="flex items-center gap-2">
          <button
            type="button"
            data-testid="catalog-comparison-back-btn"
            onClick={onClose}
            className="h-7 px-2 rounded-[6px] border border-sp-line bg-sp-surface text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer inline-flex items-center gap-1 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
          >
            <ArrowLeft className="h-3.5 w-3.5" />
            <span>{t("panels.catalogModal.compareDrawerClose")}</span>
          </button>
          <h3 className="text-sm font-semibold text-sp-text m-0">
            {t("panels.catalogModal.compareDrawerTitle")}
          </h3>
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label={t("panels.catalogModal.close")}
          className="p-1 rounded text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      <div className="flex-1 min-h-0 overflow-auto p-4">
        <table className="w-full border-collapse text-xs">
          <thead>
            <tr className="border-b border-sp-line">
              <th className="w-[132px] text-left py-2.5 pr-3 text-xs font-semibold text-sp-text-muted align-top">
                &nbsp;
              </th>
              {profiles.map(({ item }) => (
                <th
                  key={item.resourceId}
                  data-testid={`catalog-compare-col-${item.resourceId}`}
                  className="text-left py-2.5 px-3 align-top border-l border-sp-line min-w-[168px]"
                >
                  <div className="flex items-start justify-between gap-1.5">
                    <div className="min-w-0">
                      <div className="text-xs font-semibold text-sp-text leading-snug">
                        {item.name}
                      </div>
                      <div className="text-xs font-normal text-sp-text-muted mt-0.5 line-clamp-2">
                        {item.subtitle}
                      </div>
                    </div>
                    <button
                      type="button"
                      data-testid={`catalog-compare-remove-${item.resourceId}`}
                      onClick={() => onRemoveItem(item.resourceId)}
                      aria-label={t("panels.catalogModal.compareToggleRemove")}
                      className="p-0.5 rounded text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer shrink-0 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                    >
                      <X className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </th>
              ))}
            </tr>
          </thead>
          <tbody className="divide-y divide-sp-line">
            {rows.map((row) => (
              <tr key={row.key}>
                <td className="py-2.5 pr-3 text-xs font-medium text-sp-text-muted align-top">
                  {row.label}
                </td>
                {profiles.map((entry) => (
                  <td
                    key={`${row.key}-${entry.item.resourceId}`}
                    className="py-2.5 px-3 text-xs text-sp-text align-top border-l border-sp-line leading-relaxed"
                  >
                    {row.render(entry)}
                  </td>
                ))}
              </tr>
            ))}
            <tr>
              <td className="py-3 pr-3">&nbsp;</td>
              {profiles.map(({ item }) => (
                <td
                  key={`action-${item.resourceId}`}
                  className="py-3 px-3 border-l border-sp-line align-top"
                >
                  <button
                    type="button"
                    data-testid={`catalog-compare-use-${item.resourceId}`}
                    disabled={item.disabled}
                    onClick={() => onSelectSource(item)}
                    className="w-full h-8 px-2.5 rounded-[8px] bg-sp-accent-fill text-sp-accent-ink text-xs font-medium hover:opacity-90 disabled:opacity-40 cursor-pointer inline-flex items-center justify-center gap-1 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                  >
                    <span>{t("panels.catalogModal.useThisSource")}</span>
                    <ChevronRight className="h-3.5 w-3.5" />
                  </button>
                </td>
              ))}
            </tr>
          </tbody>
        </table>
      </div>
    </div>
  );
}
