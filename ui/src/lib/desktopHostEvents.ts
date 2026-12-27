/**
 * Safe Tauri & test host event subscription helper.
 * Uses `@tauri-apps/api/event` when running inside Tauri / macos_cdp_bridge,
 * and also bridges `CustomEvent("eostage-host:" + eventName)` on `window` for JSDOM tests.
 */

import { listen as tauriListen } from "@tauri-apps/api/event";

export type DesktopHostEventName =
  | "agent:stream-event"
  | "agent:live-delta"
  | "agent:workspace-sync"
  | "agent:channels-updated"
  | "workbench:aoi-changed"
  | "workbench:search-updated"
  | "workbench:file-drop"
  | "insar:pipeline-event"
  | "app-update:download-progress"
  | "download:rate-limit-cooldown"
  | "nisar:subset-mosaic-done"
  | "eostage://xyz-tile-progress"
  | "eostage:control-plane-updated";

export type WorkbenchFileDropEvent = {
  kind: "hover" | "over" | "drop" | "cancel";
  paths: string[];
  position?: { x: number; y: number } | null;
  scaleFactor?: number;
};

function readTauriInternals(): Record<string, unknown> | null {
  if (typeof window === "undefined") return null;
  const win = window as unknown as Record<string, unknown>;
  const internals = win.__TAURI_INTERNALS__;
  if (!internals || typeof internals !== "object") return null;
  return internals as Record<string, unknown>;
}

// `listen` needs both the IPC invoke and the callback registry. JSDOM stubs that only inject
// `invoke` (no transformCallback) can never subscribe natively, so skip them silently; a complete
// bridge whose native subscription is rejected must stay observable instead of being swallowed.
function hasTauriEventBridge(): boolean {
  const internals = readTauriInternals();
  return Boolean(
    internals &&
      typeof internals.invoke === "function" &&
      typeof internals.transformCallback === "function"
  );
}

export type DesktopHostEventSubscriptionStage = "listen" | "unlisten";

export interface DesktopHostEventSubscriptionFailure {
  eventName: DesktopHostEventName;
  stage: DesktopHostEventSubscriptionStage;
  error: unknown;
  message: string;
}

export interface DesktopHostEventSubscribeOptions {
  onError?: (failure: DesktopHostEventSubscriptionFailure) => void;
}

const subscriptionFailureCounts = new Map<DesktopHostEventName, number>();

// Diagnostic counter for the host events that have no polling fallback, so a denied or broken
// native subscription can be asserted in tests and inspected at runtime.
export function readDesktopHostEventSubscriptionFailures(
  eventName?: DesktopHostEventName
): number {
  if (!eventName) {
    let total = 0;
    for (const count of subscriptionFailureCounts.values()) total += count;
    return total;
  }
  return subscriptionFailureCounts.get(eventName) ?? 0;
}

export function resetDesktopHostEventSubscriptionFailures(): void {
  subscriptionFailureCounts.clear();
}

function describeHostEventError(error: unknown): string {
  if (!error) return "unknown error";
  if (error instanceof Error) return error.message || error.name;
  if (typeof error === "string") return error;
  try {
    return JSON.stringify(error) ?? String(error);
  } catch {
    return String(error);
  }
}

function reportHostEventSubscriptionFailure(
  eventName: DesktopHostEventName,
  stage: DesktopHostEventSubscriptionStage,
  error: unknown,
  onError?: (failure: DesktopHostEventSubscriptionFailure) => void
): void {
  subscriptionFailureCounts.set(eventName, (subscriptionFailureCounts.get(eventName) ?? 0) + 1);
  const message = describeHostEventError(error);
  // Several host events (update progress, file drop, rate-limit cooldown, agent live deltas,
  // AOI/search sync) have no polling fallback, so a rejected subscription must never be silent.
  console.error(
    `[desktopHostEvents] failed to ${stage} host event "${eventName}": ${message}`,
    error
  );
  if (onError) {
    try {
      onError({ eventName, stage, error, message });
    } catch {
      // A throwing diagnostic listener must not break the unsubscribe path.
    }
  }
}

export function subscribeDesktopHostEvent<T = Record<string, unknown>>(
  eventName: DesktopHostEventName,
  handler: (payload: T) => void,
  options?: DesktopHostEventSubscribeOptions
): () => void {
  if (typeof window === "undefined") {
    return () => {};
  }

  let disposed = false;
  let unlistenTauri: (() => void) | null = null;
  const onError = options?.onError;

  const customEventName = `eostage-host:${eventName}`;
  const domListener = (ev: Event) => {
    if (disposed) return;
    const custom = ev as CustomEvent<T>;
    handler(custom.detail);
  };
  window.addEventListener(customEventName, domListener);

  if (hasTauriEventBridge()) {
    tauriListen<T>(eventName, (event) => {
      if (disposed) return;
      handler(event.payload);
    })
      .then((fn) => {
        if (disposed) {
          try {
            void Promise.resolve(fn()).catch((err) =>
              reportHostEventSubscriptionFailure(eventName, "unlisten", err, onError)
            );
          } catch (err) {
            // ignore unlisten failure after unmount
            reportHostEventSubscriptionFailure(eventName, "unlisten", err, onError);
          }
        } else {
          unlistenTauri = fn;
        }
      })
      .catch((err) => {
        reportHostEventSubscriptionFailure(eventName, "listen", err, onError);
      });
  }

  return () => {
    disposed = true;
    window.removeEventListener(customEventName, domListener);
    if (unlistenTauri) {
      try {
        void Promise.resolve(unlistenTauri()).catch((err) =>
          reportHostEventSubscriptionFailure(eventName, "unlisten", err, onError)
        );
      } catch (err) {
        reportHostEventSubscriptionFailure(eventName, "unlisten", err, onError);
      }
      unlistenTauri = null;
    }
  };
}

export function emitLocalDesktopHostEvent<T = Record<string, unknown>>(
  eventName: DesktopHostEventName,
  payload: T
): void {
  if (typeof window === "undefined") return;
  const EventCtor =
    (window as unknown as { CustomEvent?: typeof CustomEvent }).CustomEvent ?? CustomEvent;
  window.dispatchEvent(new EventCtor(`eostage-host:${eventName}`, { detail: payload }));
}
