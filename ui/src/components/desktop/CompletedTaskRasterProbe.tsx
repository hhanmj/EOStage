import React, { useEffect, useState } from "react";
import {
  inspectGisRasterProbeSource,
  type RasterPixelProbeSourceAvailability,
} from "../../lib/bridge.ts";
import { RasterPixelProbePanel } from "./RasterPixelProbePanel.tsx";

export interface CompletedTaskRasterProbeProps {
  sourcePath: string;
  defaultLon?: number | null;
  defaultLat?: number | null;
}

/** Native readability gate; archive-only and invalid-raster outputs show no probe. */
export function CompletedTaskRasterProbe({
  sourcePath,
  defaultLon,
  defaultLat,
}: CompletedTaskRasterProbeProps) {
  const [availability, setAvailability] = useState<RasterPixelProbeSourceAvailability | null>(null);

  useEffect(() => {
    let cancelled = false;
    setAvailability(null);
    void inspectGisRasterProbeSource(sourcePath).then((result) => {
      if (!cancelled) setAvailability(result);
    }).catch(() => {
      if (!cancelled) setAvailability(null);
    });
    return () => {
      cancelled = true;
    };
  }, [sourcePath]);

  if (!availability?.available || !availability.source_path) return null;
  return (
    <RasterPixelProbePanel
      sourcePath={availability.source_path}
      defaultLon={defaultLon}
      defaultLat={defaultLat}
    />
  );
}
