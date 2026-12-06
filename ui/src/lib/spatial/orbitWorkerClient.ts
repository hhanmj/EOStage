/**
 * Main-thread client for orbitWorker with request coalescing (latest-wins)
 * and transparent synchronous fallback for test environments (jsdom) or strict hosts.
 */

import type { SpatialOmmSatellite } from "../desktopShellBridge.ts";
import { propagateLiveSatellites, type LiveSatellitePoint } from "./passPredictor.ts";
import type { OrbitWorkerResponse } from "./orbitWorker.ts";

export type OrbitPropagatorClient = {
  setCatalog: (satellites: readonly SpatialOmmSatellite[]) => void;
  propagate: (
    simTimeMs: number,
    maxCount: number,
    onResult: (points: LiveSatellitePoint[]) => void,
  ) => void;
  dispose: () => void;
};

type QueuedJob = {
  reqId: number;
  simTimeMs: number;
  maxCount: number;
  onResult: (points: LiveSatellitePoint[]) => void;
};

export function createOrbitPropagatorClient(): OrbitPropagatorClient {
  let currentCatalog: readonly SpatialOmmSatellite[] = [];
  let worker: Worker | null = null;
  let workerDisabled = typeof Worker === "undefined" || typeof window === "undefined";
  let disposed = false;
  let seq = 0;
  let inFlightJob: QueuedJob | null = null;
  let pendingJob: QueuedJob | null = null;

  const dispatchNext = () => {
    if (disposed || inFlightJob || !pendingJob) return;
    const job = pendingJob;
    pendingJob = null;
    if (workerDisabled || !worker) {
      job.onResult(propagateLiveSatellites(currentCatalog, job.simTimeMs, job.maxCount));
      return;
    }
    inFlightJob = job;
    try {
      worker.postMessage({
        type: "propagate",
        reqId: job.reqId,
        simTimeMs: job.simTimeMs,
        maxCount: job.maxCount,
      });
    } catch {
      workerDisabled = true;
      inFlightJob = null;
      job.onResult(propagateLiveSatellites(currentCatalog, job.simTimeMs, job.maxCount));
    }
  };

  const ensureWorker = () => {
    if (worker || workerDisabled || disposed) return;
    try {
      const w = new Worker(new URL("./orbitWorker.ts", import.meta.url), { type: "module" });
      w.onmessage = (ev: MessageEvent<OrbitWorkerResponse>) => {
        if (disposed) return;
        const msg = ev.data;
        const active = inFlightJob;
        inFlightJob = null;
        if (active && msg?.type === "propagated" && msg.reqId === active.reqId && !pendingJob) {
          active.onResult(msg.points);
        }
        dispatchNext();
      };
      w.onerror = () => {
        workerDisabled = true;
        try {
          w.terminate();
        } catch {
          // ignore
        }
        worker = null;
        const active = inFlightJob;
        inFlightJob = null;
        if (!disposed) {
          const fallbackJob = pendingJob ?? active;
          pendingJob = null;
          if (fallbackJob) {
            fallbackJob.onResult(
              propagateLiveSatellites(currentCatalog, fallbackJob.simTimeMs, fallbackJob.maxCount),
            );
          }
        }
      };
      worker = w;
    } catch {
      workerDisabled = true;
      worker = null;
    }
  };

  return {
    setCatalog(satellites) {
      if (disposed) return;
      currentCatalog = satellites;
      ensureWorker();
      if (worker && !workerDisabled) {
        try {
          worker.postMessage({ type: "set_catalog", satellites });
        } catch {
          workerDisabled = true;
        }
      }
    },
    propagate(simTimeMs, maxCount, onResult) {
      if (disposed) return;
      ensureWorker();
      seq += 1;
      pendingJob = { reqId: seq, simTimeMs, maxCount, onResult };
      dispatchNext();
    },
    dispose() {
      disposed = true;
      pendingJob = null;
      inFlightJob = null;
      if (worker) {
        try {
          worker.terminate();
        } catch {
          // ignore
        }
        worker = null;
      }
    },
  };
}
