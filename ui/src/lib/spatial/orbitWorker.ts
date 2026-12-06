/**
 * Off-main-thread Web Worker running SGP4 orbital propagation so timeline
 * scrubbing and 60fps 3D globe panning stay smooth regardless of catalog size.
 */

import type { SpatialOmmSatellite } from "../desktopShellBridge.ts";
import { propagateLiveSatellites, type LiveSatellitePoint } from "./passPredictor.ts";

export type OrbitWorkerRequest =
  | {
      type: "set_catalog";
      satellites: readonly SpatialOmmSatellite[];
    }
  | {
      type: "propagate";
      reqId: number;
      simTimeMs: number;
      maxCount: number;
    };

export type OrbitWorkerResponse = {
  type: "propagated";
  reqId: number;
  points: LiveSatellitePoint[];
};

let cachedCatalog: readonly SpatialOmmSatellite[] = [];

const workerScope = self as unknown as {
  onmessage: ((ev: MessageEvent<OrbitWorkerRequest>) => void) | null;
  postMessage: (msg: OrbitWorkerResponse) => void;
};

workerScope.onmessage = (ev: MessageEvent<OrbitWorkerRequest>) => {
  const msg = ev.data;
  if (!msg) return;
  if (msg.type === "set_catalog") {
    cachedCatalog = Array.isArray(msg.satellites) ? msg.satellites : [];
    return;
  }
  if (msg.type === "propagate") {
    const points = propagateLiveSatellites(cachedCatalog, msg.simTimeMs, msg.maxCount);
    workerScope.postMessage({
      type: "propagated",
      reqId: msg.reqId,
      points,
    });
  }
};
