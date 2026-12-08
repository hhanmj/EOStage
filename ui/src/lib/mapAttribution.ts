export type AttributionLink = {
  label: string;
  url: string;
};

const PROVIDER_LINKS: Array<{ pattern: RegExp; label: string; url: string }> = [
  { pattern: /openstreetmap/i, label: "© OpenStreetMap", url: "https://www.openstreetmap.org/copyright" },
  { pattern: /\besri\b/i, label: "© Esri", url: "https://www.esri.com/" },
  { pattern: /天地图|tianditu/i, label: "© 天地图", url: "https://lbs.tianditu.gov.cn/" },
  { pattern: /aws terrain|terrain tiles/i, label: "© AWS Terrain", url: "https://registry.opendata.aws/terrain-tiles/" },
  { pattern: /\bcarto\b/i, label: "© CARTO", url: "https://carto.com/" },
  { pattern: /opentopomap/i, label: "© OpenTopoMap", url: "https://opentopomap.org/" },
  { pattern: /\bgoogle\b/i, label: "© Google", url: "https://www.google.com/permissions/geoguidelines/" },
  { pattern: /高德地图|\bamap\b/i, label: "© 高德地图", url: "https://www.amap.com/" },
  { pattern: /\beox\b|it services gmbh/i, label: "© EOX", url: "https://eox.at/" },
  { pattern: /nasa gibs|\bnasa\b/i, label: "© NASA", url: "https://www.earthdata.nasa.gov/data/tools/" },
  { pattern: /planetary computer|\bmicrosoft\b/i, label: "© Microsoft", url: "https://planetarycomputer.microsoft.com/" },
  { pattern: /\busgs\b/i, label: "© USGS", url: "https://www.usgs.gov/" },
  { pattern: /\bhere\b/i, label: "© HERE", url: "https://www.here.com/" },
  { pattern: /garmin/i, label: "© Garmin", url: "https://www.garmin.com/" },
];

/** Turns active source credits into official, allow-listed HTTPS destinations. */
export function attributionLinksForText(text: string): AttributionLink[] {
  const links = PROVIDER_LINKS.filter((provider) => provider.pattern.test(text));
  return links.map(({ label, url }) => ({ label, url }));
}

export function uniqueAttributionLinks(texts: readonly string[]): AttributionLink[] {
  const seen = new Set<string>();
  const links: AttributionLink[] = [];
  for (const text of texts) {
    for (const link of attributionLinksForText(text)) {
      if (seen.has(link.url)) continue;
      seen.add(link.url);
      links.push(link);
    }
  }
  return links;
}
