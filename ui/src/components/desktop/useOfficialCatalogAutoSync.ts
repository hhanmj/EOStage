import { useCallback, useEffect, useRef, useState } from "react";
import { eostageAccountSyncModels } from "@/shell/api/eostageAccount";
import { notifyChannelsChanged } from "@/shell/api/agentChannelsEvents";

/**
 * Startup catalog synchronization is successful only after the public request
 * completes. Failures stay retryable, while concurrent triggers share one request.
 */
export function useOfficialCatalogAutoSync() {
  const inFlightRef = useRef(false);
  const succeededRef = useRef(false);
  const mountedRef = useRef(true);
  const [syncing, setSyncing] = useState(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const sync = useCallback(async (): Promise<boolean> => {
    if (inFlightRef.current || succeededRef.current) return false;
    inFlightRef.current = true;
    setSyncing(true);
    try {
      await eostageAccountSyncModels();
      succeededRef.current = true;
      if (mountedRef.current) notifyChannelsChanged();
      return true;
    } catch (error) {
      // Do not latch failed startup attempts: offline installs must recover on
      // the next account refresh or explicit public-catalog retry.
      succeededRef.current = false;
      throw error;
    } finally {
      inFlightRef.current = false;
      if (mountedRef.current) setSyncing(false);
    }
  }, []);

  const reset = useCallback(() => {
    succeededRef.current = false;
  }, []);

  return { sync, reset, syncing };
}
