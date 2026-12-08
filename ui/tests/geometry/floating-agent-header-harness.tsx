import React from "react";
import { createRoot } from "react-dom/client";
import { I18nProvider } from "@/i18n";
import { FloatingAgentDialog } from "@/components/desktop/FloatingAgentDialog";
import { buildInsarLiveContextSnapshot } from "@/lib/insarLiveContext";
import "@/index.css";

const params = new URLSearchParams(window.location.search);
const modelId = params.get("model") ?? "demo-chat-model";
const historyCount = Number(params.get("history") ?? "0");

const historySessions = Array.from({ length: historyCount }, (_, index) => ({
  session_id: `geometry-saved-${index}`,
  title: `Saved thread ${index}`,
  created_at: "2026-02-01T00:00:00Z",
  updated_at: "2026-02-02T00:00:00Z",
  run_ids: [],
  ephemeral: false,
}));

createRoot(document.getElementById("root")!).render(
  <I18nProvider>
    <div style={{ position: "relative", width: 700, height: 800 }}>
      <FloatingAgentDialog
        moduleTitle={params.get("title") ?? "InSAR Companion"}
        contextBadge="04 · MintPy"
        insarContext={buildInsarLiveContextSnapshot({
          capturedAt: "2026-03-01T00:00:00Z",
          activeModule: "04",
          stageLabel: "MintPy inversion",
          earthdataReady: true,
          earthdataStatus: "ready",
          mintpyReady: true,
          mintpyVersion: "mintpy-1.5",
          sceneCount: 8,
          pairCount: 14,
          stackReady: true,
          recentErrors: [],
        })}
        quickPrompts={["Check"]}
        open
        hideTrigger
        onOpenFullAgent={() => {}}
        agentBridgeOverride={{
          channelsGet: async () => [{
            id: "geometry-channel",
            display_name: "Geometry",
            protocol: "openai_chat_completions",
            base_url: "https://example.invalid/v1",
            model: modelId,
            models: [{ id: modelId, input_types: ["text"], reasoning_levels: [] }],
            key_ready: true,
            is_default: true,
          }],
          sessionsCreate: async () => ({ session_id: "geometry-session" }),
          sessionsPromote: async (sessionId) => ({
            session_id: sessionId,
            title: "geometry",
            created_at: "2026-02-01T00:00:00Z",
            updated_at: "2026-02-02T00:00:00Z",
            run_ids: [],
            ephemeral: false,
          }),
          sessionsList: async () => historySessions,
          send: async () => "geometry-run",
          streamPoll: async () => ({ cursor: 0, events: [] }),
          runCancel: async () => ({ cancelled: true }),
        }}
      />
    </div>
  </I18nProvider>,
);
