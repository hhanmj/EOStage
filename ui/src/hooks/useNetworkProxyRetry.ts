import { useState, useEffect, useMemo, useCallback, useRef } from "react";
import { t, type MessageKey } from "../i18n/index.ts";
import { emitTopToast } from "../components/ui/TopCenterToast.tsx";
import {
  getLastKnownNetworkSettings,
  getNetworkSettings,
  subscribeNetworkSettingsChanges,
  switchChannelToSystemProxy,
  type NetworkSettings,
} from "../lib/bridge.ts";
import type { SourceChannelId } from "../shell/api/types.ts";
import {
  DEFAULT_GLOBAL_PROXY_MODE,
  projectProxyMode,
  resolveNetworkChannelForContext,
  shouldOfferSwitchToSystemProxyRetry,
  type NetworkChannelLookupContext,
} from "../shell/api/networkSettingsLogic.ts";

export interface UseNetworkProxyRetryOptions {
  /** Only evaluate and hydrate network settings when an active failure exists. */
  enabled: boolean;
  context: NetworkChannelLookupContext;
  codes?: readonly (string | null | undefined)[] | null;
  message?: string | null;
}

export interface UseNetworkProxyRetryResult {
  canSwitchToSystemProxyAndRetry: boolean;
  targetChannel: SourceChannelId | null;
  switchingProxy: boolean;
  switchToSystemProxyAndRetry: (
    onRetry: () => void | Promise<unknown>,
  ) => Promise<boolean>;
}

export function useNetworkProxyRetry({
  enabled,
  context,
  codes,
  message,
}: UseNetworkProxyRetryOptions): UseNetworkProxyRetryResult {
  const [settings, setSettings] = useState<NetworkSettings | null>(() =>
    getLastKnownNetworkSettings(),
  );
  const [switchingProxy, setSwitchingProxy] = useState(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    return subscribeNetworkSettingsChanges((next) => {
      if (mountedRef.current) {
        setSettings(next);
      }
    });
  }, []);

  useEffect(() => {
    if (!enabled) return;
    if (getLastKnownNetworkSettings()) {
      setSettings(getLastKnownNetworkSettings());
      return;
    }
    let cancelled = false;
    void getNetworkSettings()
      .then((res) => {
        if (!cancelled && mountedRef.current && res.ok) {
          setSettings(res);
        }
      })
      .catch(() => {
        // Keep default fallback when backend settings read is unavailable.
      });
    return () => {
      cancelled = true;
    };
  }, [enabled]);

  const targetChannel = useMemo(() => {
    if (!enabled) return null;
    return resolveNetworkChannelForContext(context);
  }, [
    enabled,
    context.channelId,
    context.demSource,
    context.providerId,
    context.datasetId,
    context.resourceId,
    context.errorText,
  ]);

  const canSwitchToSystemProxyAndRetry = useMemo(() => {
    if (!enabled || !targetChannel) return false;
    const globalMode = settings ? projectProxyMode(settings) : DEFAULT_GLOBAL_PROXY_MODE;
    return shouldOfferSwitchToSystemProxyRetry({
      globalMode,
      sourceOverrides: settings?.source_overrides ?? null,
      channelId: targetChannel,
      codes,
      message,
    });
  }, [enabled, targetChannel, settings, codes, message]);

  const switchToSystemProxyAndRetry = useCallback(
    async (onRetry: () => void | Promise<unknown>): Promise<boolean> => {
      if (!targetChannel || switchingProxy) return false;
      setSwitchingProxy(true);
      try {
        const res = await switchChannelToSystemProxy(targetChannel);
        if (!res.ok) {
          return false;
        }
        const channelLabel = t(`settings.network.channels.${targetChannel}` as MessageKey);
        emitTopToast({
          text: t("settings.network.switchedChannelToSystemProxyToast", {
            channel: channelLabel,
          }),
        });
        await onRetry();
        return true;
      } finally {
        if (mountedRef.current) {
          setSwitchingProxy(false);
        }
      }
    },
    [targetChannel, switchingProxy],
  );

  return {
    canSwitchToSystemProxyAndRetry,
    targetChannel,
    switchingProxy,
    switchToSystemProxyAndRetry,
  };
}
