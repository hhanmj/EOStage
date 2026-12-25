import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Blocks,
  Check,
  PanelRightOpen,
  RefreshCw,
  ShieldAlert,
  X,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { getDesktopShellBridge } from "@/lib/desktopShellBridge";
import {
  MCP_APP_DEFAULT_HEIGHT_PX,
  buildMcpThemeTokens,
  clampMcpAppHeight,
  createMcpAppHostMessageHandler,
  formatMcpCardTitle,
  type McpAppCallToolResponse,
  type McpUiResourceMountResponse,
} from "@/lib/mcpAppBridge";

const APPROVAL_SETTLEMENT_MS = 250;

export interface McpAppFrameProps {
  connectorId: string;
  resourceUri: string;
  title?: string;
  toolName?: string;
  sessionId?: string | null;
  mode?: "inline" | "aux_pane";
  /** Optional preloaded mount payload (used in deterministic tests and offline fixtures). */
  preloadedMount?: McpUiResourceMountResponse | null;
  /** Optional custom tool-call executor override (for tests or custom hosts). */
  onCallToolOverride?: (
    mountToken: string,
    connectorId: string,
    toolName: string,
    args: Record<string, unknown>,
  ) => Promise<McpAppCallToolResponse>;
  /** Optional custom approval resolver override (for tests or custom hosts). */
  onApproveToolOverride?: (
    approvalId: string,
    approved: boolean,
  ) => Promise<McpAppCallToolResponse>;
  /** Optional unmount hook override (for tests). */
  onUnmountOverride?: (mountToken: string) => Promise<boolean> | void;
  /** Optional click-settlement delay override in ms (defaults to 250ms). */
  approvalSettlementMs?: number;
  onOpenInAuxPane?: (descriptor: {
    connectorId: string;
    resourceUri: string;
    title: string;
    toolName?: string;
  }) => void;
  onCloseAuxPane?: () => void;
  onSendMessage?: (text: string) => void;
  className?: string;
}

interface PendingApprovalPrompt {
  approvalId: string;
  connectorId: string;
  toolName: string;
  argsPreview: string;
  resolve: (outcome: McpAppCallToolResponse) => void;
  reject: (err: Error) => void;
}

function isDocumentDark(): boolean {
  if (typeof document === "undefined") return false;
  return (
    document.documentElement.classList.contains("dark") ||
    document.documentElement.getAttribute("data-theme") === "dark"
  );
}

export const McpAppFrame: React.FC<McpAppFrameProps> = ({
  connectorId,
  resourceUri,
  title,
  toolName,
  sessionId = null,
  mode = "inline",
  preloadedMount = null,
  onCallToolOverride,
  onApproveToolOverride,
  onUnmountOverride,
  approvalSettlementMs = APPROVAL_SETTLEMENT_MS,
  onOpenInAuxPane,
  onCloseAuxPane,
  onSendMessage,
  className,
}) => {
  const { t, locale } = useI18n();
  const displayTitle = useMemo(
    () => title?.trim() || formatMcpCardTitle(resourceUri, toolName),
    [resourceUri, title, toolName],
  );

  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const rafResizeRef = useRef<number | null>(null);
  const activeMountTokenRef = useRef<string | null>(preloadedMount?.mount_token ?? null);
  const approvalQueueRef = useRef<PendingApprovalPrompt[]>([]);
  const [mount, setMount] = useState<McpUiResourceMountResponse | null>(preloadedMount);
  const [loading, setLoading] = useState<boolean>(!preloadedMount);
  const [error, setError] = useState<string | null>(null);
  const [reloadNonce, setReloadNonce] = useState<number>(0);
  const [heightPx, setHeightPx] = useState<number>(MCP_APP_DEFAULT_HEIGHT_PX);
  const [approvalQueue, setApprovalQueue] = useState<PendingApprovalPrompt[]>([]);
  const [approvalBusy, setApprovalBusy] = useState<boolean>(false);
  const [settledApprovalId, setSettledApprovalId] = useState<string | null>(null);

  const currentApproval = approvalQueue[0] ?? null;
  const currentApprovalId = currentApproval?.approvalId ?? null;
  const isApprovalSettled =
    currentApprovalId !== null &&
    (approvalSettlementMs <= 0 || settledApprovalId === currentApprovalId);

  useEffect(() => {
    approvalQueueRef.current = approvalQueue;
  }, [approvalQueue]);

  // Click-settlement guard whenever the active approval prompt changes (prevents clickjacking)
  useEffect(() => {
    if (!currentApprovalId || approvalSettlementMs <= 0) {
      setSettledApprovalId(null);
      return;
    }
    setSettledApprovalId(null);
    const timer = setTimeout(() => {
      setSettledApprovalId(currentApprovalId);
    }, approvalSettlementMs);
    return () => clearTimeout(timer);
  }, [currentApprovalId, approvalSettlementMs]);

  const unmountRustSession = useCallback(
    (token: string | null) => {
      if (!token) return;
      if (onUnmountOverride) {
        void Promise.resolve(onUnmountOverride(token)).catch(() => {});
        return;
      }
      try {
        const bridge = getDesktopShellBridge();
        if (bridge?.application?.mcpAppUnmount) {
          void bridge.application.mcpAppUnmount(token).catch(() => {});
        }
      } catch {
        // Ignore when running outside a registered Tauri shell (e.g. unit/jsdom tests)
      }
    },
    [onUnmountOverride],
  );

  // Destroy active Rust mount session and reject queued approval promises on unmount
  useEffect(() => {
    return () => {
      const token = activeMountTokenRef.current;
      activeMountTokenRef.current = null;
      unmountRustSession(token);
      for (const item of approvalQueueRef.current) {
        item.reject(new Error("MCP_APP_UNMOUNTED"));
      }
      approvalQueueRef.current = [];
    };
  }, [unmountRustSession]);

  // Keep preloadedMount synced if provided by caller
  useEffect(() => {
    if (preloadedMount) {
      const prev = activeMountTokenRef.current;
      if (prev && prev !== preloadedMount.mount_token) {
        unmountRustSession(prev);
      }
      activeMountTokenRef.current = preloadedMount.mount_token;
      setMount(preloadedMount);
      setLoading(false);
      setError(null);
    }
  }, [preloadedMount, unmountRustSession]);

  // Fetch sanitized + CSP-wrapped HTML + per-mount 128-bit nonce from Rust host
  useEffect(() => {
    if (preloadedMount) return;
    let cancelled = false;
    setLoading(true);
    setError(null);

    const load = async () => {
      try {
        const bridge = getDesktopShellBridge();
        if (!bridge?.application?.mcpReadUiResource) {
          throw new Error("MCP_UI_BRIDGE_UNAVAILABLE");
        }
        const res = (await bridge.application.mcpReadUiResource(
          connectorId,
          resourceUri,
          sessionId,
        )) as McpUiResourceMountResponse;
        if (cancelled) {
          unmountRustSession(res.mount_token);
          return;
        }
        const prev = activeMountTokenRef.current;
        if (prev && prev !== res.mount_token) {
          unmountRustSession(prev);
        }
        activeMountTokenRef.current = res.mount_token;
        setMount(res);
        setLoading(false);
      } catch (err) {
        if (!cancelled) {
          const msg = err instanceof Error ? err.message : String(err);
          setError(msg);
          setLoading(false);
        }
      }
    };

    void load();
    return () => {
      cancelled = true;
    };
  }, [connectorId, preloadedMount, reloadNonce, resourceUri, sessionId, unmountRustSession]);

  const scheduleHeightUpdate = useCallback((nextRawHeight: number) => {
    const clamped = clampMcpAppHeight(nextRawHeight);
    if (typeof window !== "undefined" && typeof window.requestAnimationFrame === "function") {
      if (rafResizeRef.current !== null) {
        window.cancelAnimationFrame(rafResizeRef.current);
      }
      rafResizeRef.current = window.requestAnimationFrame(() => {
        rafResizeRef.current = null;
        setHeightPx(clamped);
      });
    } else {
      setHeightPx(clamped);
    }
  }, []);

  useEffect(() => {
    return () => {
      if (
        rafResizeRef.current !== null &&
        typeof window !== "undefined" &&
        typeof window.cancelAnimationFrame === "function"
      ) {
        window.cancelAnimationFrame(rafResizeRef.current);
      }
    };
  }, []);

  const postToIframe = useCallback((payload: unknown) => {
    const win = iframeRef.current?.contentWindow;
    if (!win) return;
    // Sandboxed srcdoc iframe without allow-same-origin has opaque origin ("null"),
    // so targetOrigin must be "*" while every payload is bound to the 128-bit nonce
    // and inbound verification strictly checks event.source === iframe.contentWindow.
    win.postMessage(payload, "*");
  }, []);

  const handleCallTool = useCallback(
    async (
      requestedToolName: string,
      args: Record<string, unknown>,
    ): Promise<McpAppCallToolResponse> => {
      if (!mount) {
        throw new Error("MCP_APP_NOT_MOUNTED");
      }
      let response: McpAppCallToolResponse;
      if (onCallToolOverride) {
        response = await onCallToolOverride(
          mount.mount_token,
          mount.connector_id,
          requestedToolName,
          args,
        );
      } else {
        const bridge = getDesktopShellBridge();
        if (!bridge?.application?.mcpAppCallTool) {
          throw new Error("MCP_APP_BRIDGE_UNAVAILABLE");
        }
        response = (await bridge.application.mcpAppCallTool(
          mount.mount_token,
          mount.connector_id,
          requestedToolName,
          args,
          sessionId,
        )) as McpAppCallToolResponse;
      }

      if (response.status !== "approval_required" || !response.approval_id) {
        return response;
      }

      // Enqueue FIFO approval prompt so concurrent calls never overwrite an active prompt
      const approvalId = response.approval_id;
      const argsPreview = (() => {
        try {
          const serialized = JSON.stringify(args);
          return serialized.length > 180 ? `${serialized.slice(0, 177)}...` : serialized;
        } catch {
          return "{}";
        }
      })();

      return await new Promise<McpAppCallToolResponse>((resolve, reject) => {
        setApprovalQueue((prev) => [
          ...prev,
          {
            approvalId,
            connectorId: mount.connector_id,
            toolName: requestedToolName,
            argsPreview,
            resolve,
            reject,
          },
        ]);
      });
    },
    [mount, onCallToolOverride, sessionId],
  );

  const resolvePendingApproval = useCallback(
    async (approved: boolean) => {
      if (!currentApproval || approvalBusy || !isApprovalSettled) return;
      const current = currentApproval;
      setApprovalBusy(true);
      try {
        let outcome: McpAppCallToolResponse;
        if (onApproveToolOverride) {
          outcome = await onApproveToolOverride(current.approvalId, approved);
        } else {
          const bridge = getDesktopShellBridge();
          if (!bridge?.application?.mcpAppApproveTool) {
            throw new Error("MCP_APP_BRIDGE_UNAVAILABLE");
          }
          outcome = (await bridge.application.mcpAppApproveTool(
            current.approvalId,
            approved,
          )) as McpAppCallToolResponse;
        }
        setApprovalQueue((prev) => prev.filter((item) => item.approvalId !== current.approvalId));
        current.resolve(outcome);
      } catch (err) {
        const errorObj = err instanceof Error ? err : new Error(String(err));
        setApprovalQueue((prev) => prev.filter((item) => item.approvalId !== current.approvalId));
        current.reject(errorObj);
      } finally {
        setApprovalBusy(false);
      }
    },
    [approvalBusy, currentApproval, isApprovalSettled, onApproveToolOverride],
  );

  // Strict event.source + 128-bit nonce bidirectional JSON-RPC 2.0 listener
  useEffect(() => {
    if (!mount || typeof window === "undefined") return;
    const handler = createMcpAppHostMessageHandler(() => iframeRef.current?.contentWindow, {
      connectorId: mount.connector_id,
      resourceUri: mount.resource_uri,
      nonce: mount.nonce,
      locale,
      getThemeTokens: () => buildMcpThemeTokens(isDocumentDark()),
      postToIframe,
      onResize: scheduleHeightUpdate,
      onCallTool: handleCallTool,
      onToggleAuxPane: (open, requestedTitle, opts) => {
        const action = opts?.action ?? (open ? "open" : "close");
        const targetUri = opts?.resourceUri || mount.resource_uri;
        if (action === "close" || (action === "toggle" && mode === "aux_pane")) {
          onCloseAuxPane?.();
        } else {
          onOpenInAuxPane?.({
            connectorId: mount.connector_id,
            resourceUri: targetUri,
            title: requestedTitle || displayTitle,
            toolName,
          });
        }
      },
      onSendMessage,
    });

    const onMessage = (ev: MessageEvent) => {
      void handler(ev);
    };
    window.addEventListener("message", onMessage);
    return () => {
      window.removeEventListener("message", onMessage);
    };
  }, [
    displayTitle,
    handleCallTool,
    locale,
    mode,
    mount,
    onCloseAuxPane,
    onOpenInAuxPane,
    onSendMessage,
    postToIframe,
    scheduleHeightUpdate,
    toolName,
  ]);

  // Automatic Light/Dark sp-* theme + locale sync into the mounted iframe
  useEffect(() => {
    if (!mount || typeof document === "undefined") {
      return;
    }
    const pushTheme = () => {
      postToIframe({
        jsonrpc: "2.0",
        method: "ui/notifications/theme-changed",
        nonce: mount.nonce,
        params: { theme: buildMcpThemeTokens(isDocumentDark()), locale },
      });
    };
    pushTheme();
    if (typeof MutationObserver === "undefined") {
      return;
    }
    const observer = new MutationObserver(pushTheme);
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["class", "data-theme"],
    });
    const spModern = document.querySelector(".sp-modern");
    if (spModern && spModern !== document.documentElement) {
      observer.observe(spModern, {
        attributes: true,
        attributeFilter: ["class", "data-theme"],
      });
    }
    return () => observer.disconnect();
  }, [locale, mount, postToIframe]);

  const isAux = mode === "aux_pane";

  return (
    <div
      data-testid="mcp-app-frame"
      data-connector-id={connectorId}
      data-resource-uri={resourceUri}
      data-mode={mode}
      className={cn(
        "flex flex-col overflow-hidden rounded-sp-card border border-sp-line bg-sp-card shadow-card",
        isAux ? "h-full w-full rounded-none border-0 shadow-none" : "w-full my-2",
        className,
      )}
    >
      {/* Header bar */}
      <div className="flex items-center justify-between gap-2 border-b border-sp-line bg-sp-surface px-3 py-2 text-xs">
        <div className="flex min-w-0 items-center gap-2">
          <Blocks className="h-3.5 w-3.5 shrink-0 text-sp-accent" strokeWidth={2} />
          <span className="truncate font-semibold text-sp-text" title={displayTitle}>
            {displayTitle}
          </span>
          <span className="shrink-0 rounded-full border border-sp-line bg-sp-surface-muted px-2 py-0.5 text-xs text-sp-text-secondary">
            {connectorId}
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {!preloadedMount && (
            <button
              type="button"
              data-testid="mcp-app-reload-btn"
              onClick={() => setReloadNonce((n) => n + 1)}
              title={t("agent.mcpApps.reload")}
              aria-label={t("agent.mcpApps.reload")}
              className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              <RefreshCw className="h-3 w-3" />
            </button>
          )}
          {!isAux && onOpenInAuxPane && (
            <button
              type="button"
              data-testid="mcp-app-open-aux-btn"
              onClick={() =>
                onOpenInAuxPane({
                  connectorId,
                  resourceUri,
                  title: displayTitle,
                  toolName,
                })
              }
              title={t("agent.mcpApps.openInAuxPane")}
              aria-label={t("agent.mcpApps.openInAuxPane")}
              className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              <PanelRightOpen className="h-3.5 w-3.5" />
            </button>
          )}
          {isAux && onCloseAuxPane && (
            <button
              type="button"
              data-testid="mcp-app-close-aux-btn"
              onClick={onCloseAuxPane}
              title={t("agent.mcpApps.closeAuxPane")}
              aria-label={t("agent.mcpApps.closeAuxPane")}
              className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
      </div>

      {/* PermissionMode approval banner (FIFO queued with click-settlement guard) */}
      {currentApproval && (
        <div
          data-testid="mcp-app-approval-banner"
          data-approval-id={currentApproval.approvalId}
          data-queue-length={approvalQueue.length}
          className="flex flex-col gap-2 border-b border-sp-line bg-sp-surface-muted px-3 py-2 text-xs"
        >
          <div className="flex items-start gap-2">
            <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0 text-sp-accent" />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-2 font-semibold text-sp-text">
                <span>{t("agent.mcpApps.approvalTitle")}</span>
                {approvalQueue.length > 1 && (
                  <span
                    data-testid="mcp-app-approval-queue-badge"
                    className="rounded-full border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs text-sp-text-muted"
                  >
                    +{approvalQueue.length - 1}
                  </span>
                )}
              </div>
              <div className="mt-1 text-sp-text-secondary">
                {t("agent.mcpApps.approvalDesc", {
                  connector: currentApproval.connectorId,
                  tool: currentApproval.toolName,
                })}
              </div>
              <code className="mt-1 block truncate rounded-sp-sm bg-sp-surface px-2 py-1 font-mono text-xs text-sp-text-secondary border border-sp-line">
                {currentApproval.argsPreview}
              </code>
            </div>
          </div>
          <div className="flex items-center justify-end gap-2">
            <button
              type="button"
              data-testid="mcp-app-approval-deny"
              disabled={approvalBusy || !isApprovalSettled}
              onClick={() => void resolvePendingApproval(false)}
              className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-3 py-1 text-xs font-semibold text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer disabled:opacity-50"
            >
              <X className="h-3 w-3" />
              {t("agent.mcpApps.denyBtn")}
            </button>
            <button
              type="button"
              data-testid="mcp-app-approval-allow"
              disabled={approvalBusy || !isApprovalSettled}
              onClick={() => void resolvePendingApproval(true)}
              className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-accent px-3 py-1 text-xs font-semibold text-sp-accent-ink hover:opacity-90 cursor-pointer disabled:opacity-50"
            >
              <Check className="h-3 w-3" />
              {t("agent.mcpApps.approveBtn")}
            </button>
          </div>
        </div>
      )}

      {/* Body: loading skeleton, error state, or strictly sandboxed iframe */}
      {loading && (
        <div
          data-testid="mcp-app-loading"
          style={{ height: isAux ? "100%" : `${MCP_APP_DEFAULT_HEIGHT_PX}px` }}
          className="flex flex-1 items-center justify-center bg-sp-surface text-xs text-sp-text-secondary"
        >
          {t("agent.mcpApps.loading")}
        </div>
      )}

      {!loading && error && (
        <div
          data-testid="mcp-app-error"
          className="flex flex-col items-start gap-2 bg-sp-surface p-3 text-xs text-sp-text-secondary"
        >
          <div className="flex items-center gap-2 text-sp-text">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-sp-warning-text" />
            <span>{t("agent.mcpApps.loadFailed", { error })}</span>
          </div>
          <button
            type="button"
            onClick={() => setReloadNonce((n) => n + 1)}
            className="rounded-sp-sm border border-sp-line bg-sp-elevated px-2 py-1 text-xs text-sp-text hover:bg-sp-hover cursor-pointer"
          >
            {t("agent.mcpApps.retry")}
          </button>
        </div>
      )}

      {!loading && !error && mount && (() => {
        const sandboxUrl =
          typeof mount.sandbox_url === "string" &&
          /^http:\/\/127\.0\.0\.1:\d+\/mcp-app-frame\/[0-9a-f]{32}$/.test(mount.sandbox_url)
            ? mount.sandbox_url
            : null;
        return (
          <iframe
            ref={iframeRef}
            data-testid="mcp-app-iframe"
            title={t("agent.mcpApps.frameTitle", { title: displayTitle })}
            sandbox="allow-scripts"
            referrerPolicy="no-referrer"
            {...(sandboxUrl ? { src: sandboxUrl } : { srcDoc: mount.html })}
            style={
              isAux
                ? { contain: "layout style" }
                : {
                    height: `${heightPx}px`,
                    contain: "layout style",
                    transition: "height 120ms ease-out",
                  }
            }
            className={cn(
              "w-full border-0 bg-sp-surface",
              isAux ? "flex-1 min-h-0 h-full" : "block",
            )}
          />
        );
      })()}
    </div>
  );
};
