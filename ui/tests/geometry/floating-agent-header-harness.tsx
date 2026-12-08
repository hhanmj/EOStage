import React from "react";
import { createRoot } from "react-dom/client";
import { I18nProvider } from "@/i18n";
import { FloatingAgentDialog } from "@/components/desktop/FloatingAgentDialog";
import "@/index.css";

const params = new URLSearchParams(window.location.search);
const modelId = params.get("model") ?? "demo-chat-model";

createRoot(document.getElementById("root")!).render(
  <I18nProvider>
    <div style={{ position: "relative", width: 700, height: 800 }}>
      <FloatingAgentDialog
        moduleTitle={params.get("title") ?? "InSAR Companion"}
        contextBadge="04 · MintPy"
        insarContext={{
          schema_version: 3,
          captured_at: "2026-03-01T00:00:00Z",
          workflow: { stage: "pairing" },
          readiness: { ready: true },
        }}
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
          send: async () => "geometry-run",
          streamPoll: async () => ({ cursor: 0, events: [] }),
          runCancel: async () => ({ cancelled: true }),
        }}
      />
    </div>
  </I18nProvider>,
);
