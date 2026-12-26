import React from "react";
import { Blocks } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import type { AuxPanelTabId, McpAuxPaneDescriptor } from "@/shell/api/agentPanelLogic";
import { McpAppFrame } from "./McpAppFrame";

export interface McpAuxPaneHostProps {
  tabs: readonly McpAuxPaneDescriptor[];
  activeTabId: AuxPanelTabId | null;
  visible: boolean;
  sessionId?: string | null;
  onCloseTab: (tabId: AuxPanelTabId) => void;
  onSendMessage?: (text: string) => void;
}

/**
 * Persistent hidden-mount container for MCP App `aux_pane` tabs (max 4, LRU-evicted).
 * Keeping inactive tabs mounted with `hidden` preserves interactive iframe state
 * when the user switches between `map`, `results`, `task`, `files`, and `aux:*` tabs.
 */
export const McpAuxPaneHost: React.FC<McpAuxPaneHostProps> = ({
  tabs,
  activeTabId,
  visible,
  sessionId = null,
  onCloseTab,
  onSendMessage,
}) => {
  const { t } = useI18n();

  if (tabs.length === 0) {
    if (!visible) return null;
    return (
      <div
        data-testid="mcp-aux-pane-empty"
        className="flex flex-1 flex-col items-center justify-center gap-2 p-6 text-xs text-sp-text-secondary bg-sp-surface"
      >
        <Blocks className="h-5 w-5 opacity-60" />
        <span>{t("agent.mcpApps.auxPaneEmpty")}</span>
      </div>
    );
  }

  return (
    <div
      data-testid="mcp-aux-pane-host"
      className={cn(
        "flex-1 min-h-0 flex-col overflow-hidden bg-sp-surface",
        visible ? "flex" : "hidden",
      )}
    >
      {tabs.map((tab) => {
        const isActive = visible && tab.id === activeTabId;
        return (
          <div
            key={tab.id}
            data-testid={`mcp-aux-pane-panel-${tab.id}`}
            className={cn("flex-1 min-h-0 flex-col overflow-hidden", isActive ? "flex" : "hidden")}
          >
            <McpAppFrame
              connectorId={tab.connectorId}
              resourceUri={tab.resourceUri}
              title={tab.title}
              toolName={tab.toolName}
              sessionId={sessionId}
              mode="aux_pane"
              onCloseAuxPane={() => onCloseTab(tab.id)}
              onSendMessage={onSendMessage}
            />
          </div>
        );
      })}
    </div>
  );
};
