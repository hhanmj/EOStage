import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import type {
  AcpHistorySessionMetadata,
  AcpQuestionEvent,
} from "@/lib/acpClient";
import {
  AcpQuestionCard,
  type AcpQuestionSubmission,
} from "./AcpQuestionCard";
import { AcpSessionControlsBar } from "../AcpSessionControlsBar";

test.afterEach(() => {
  cleanup();
});

test("AcpQuestionCard single-select and free-text validation uses zero native radio inputs", async () => {
  const submissions: AcpQuestionSubmission[] = [];
  const ev: AcpQuestionEvent = {
    sessionId: "acp-sess-1",
    agentSessionId: "agent-1",
    requestId: "q-single-1",
    source: "request",
    expectsResponse: true,
    title: "Confirm AOICRS",
    prompt: "Which CRS should be exported?",
    multiSelect: false,
    allowFreeText: true,
    options: [
      { id: "epsg4326", label: "EPSG:4326", description: "WGS84 geographic" },
      { id: "epsg3857", label: "EPSG:3857", description: "Web Mercator" },
    ],
    questions: [],
  };

  const view = render(
    <AcpQuestionCard
      event={ev}
      status="pending"
      onSubmit={(sub) => {
        submissions.push(sub);
      }}
    />,
  );

  // Dark mode WKWebView rule: zero native radio/checkbox inputs.
  assert.equal(view.container.querySelectorAll('input[type="radio"]').length, 0);
  assert.equal(view.container.querySelectorAll('input[type="checkbox"]').length, 0);

  const submitBtn = view.getByTestId("acp-question-submit-q-single-1") as HTMLButtonElement;
  assert.equal(submitBtn.disabled, true, "empty submission must be disabled");

  fireEvent.click(view.getByTestId("acp-question-option-epsg4326"));
  assert.equal(submitBtn.disabled, false);

  const opt2 = view.getByTestId("acp-question-option-epsg3857");
  fireEvent.click(opt2);
  assert.equal(opt2.getAttribute("aria-checked"), "true");
  assert.equal(
    view.getByTestId("acp-question-option-epsg4326").getAttribute("aria-checked"),
    "false",
  );

  fireEvent.change(view.getByTestId("acp-question-freetext-q-single-1"), {
    target: { value: "Keep original nodata" },
  });
  fireEvent.click(submitBtn);

  assert.equal(submissions.length, 1);
  assert.deepEqual(submissions[0], {
    cancelled: false,
    selectedOptionIds: ["epsg3857"],
    freeText: "Keep original nodata",
    answers: [],
  });
});

test("AcpQuestionCard multi-question layout supports mixed single/multi-select, cancel, notification-only, and error states", () => {
  const submissions: AcpQuestionSubmission[] = [];
  const multiEv: AcpQuestionEvent = {
    sessionId: "acp-sess-2",
    agentSessionId: "agent-2",
    requestId: "q-multi-1",
    source: "request",
    expectsResponse: true,
    prompt: "Configure processing options",
    multiSelect: false,
    allowFreeText: false,
    options: [],
    questions: [
      {
        id: "q1",
        header: "Orbit",
        question: "Pass direction?",
        multiSelect: false,
        allowFreeText: false,
        options: [
          { id: "asc", label: "Ascending" },
          { id: "desc", label: "Descending" },
        ],
      },
      {
        id: "q2",
        header: "Outputs",
        question: "Select layers",
        multiSelect: true,
        allowFreeText: false,
        options: [
          { id: "vel", label: "Velocity" },
          { id: "coh", label: "Coherence" },
        ],
      },
    ],
  };

  const view = render(
    <AcpQuestionCard
      event={multiEv}
      status="pending"
      errorMessage="Network error"
      onSubmit={(sub) => {
        submissions.push(sub);
      }}
    />,
  );

  assert.ok(view.getByTestId("acp-question-error-q-multi-1").textContent?.includes("Network error"));
  const submitBtn = view.getByTestId("acp-question-submit-q-multi-1") as HTMLButtonElement;
  assert.equal(submitBtn.disabled, true);

  fireEvent.click(view.getByTestId("acp-question-option-q1-asc"));
  assert.equal(submitBtn.disabled, true, "second question still unanswered");

  fireEvent.click(view.getByTestId("acp-question-option-q2-vel"));
  fireEvent.click(view.getByTestId("acp-question-option-q2-coh"));
  assert.equal(submitBtn.disabled, false);

  fireEvent.click(submitBtn);
  assert.equal(submissions.length, 1);
  assert.deepEqual(submissions[0].answers, [
    { questionId: "q1", selectedOptionIds: ["asc"] },
    { questionId: "q2", selectedOptionIds: ["vel", "coh"] },
  ]);

  // Cancel sends cancelled: true
  fireEvent.click(view.getByTestId("acp-question-cancel-q-multi-1"));
  assert.equal(submissions.length, 2);
  assert.equal(submissions[1].cancelled, true);

  cleanup();

  // Notification-only card hides submit/cancel controls
  const notifView = render(
    <AcpQuestionCard
      event={{
        ...multiEv,
        requestId: "q-notif-1",
        expectsResponse: false,
        source: "notification",
        questions: [],
        options: [],
        prompt: "FYI notice",
      }}
      status="pending"
      onSubmit={() => {}}
    />,
  );
  assert.equal(notifView.queryByTestId("acp-question-submit-q-notif-1"), null);
  assert.equal(notifView.queryByTestId("acp-question-cancel-q-notif-1"), null);
});

test("AcpSessionControlsBar supports history popover resume/inline delete, sub-model switch, and read-only banner", async () => {
  let resumedId: string | null = null;
  let deletedId: string | null = null;
  let switchedModel: string | null = null;
  let newSessionClicked = false;
  let refreshed = 0;

  const history: AcpHistorySessionMetadata[] = [
    {
      id: "acph-1",
      adapterId: "gemini_cli",
      adapterLabel: "Gemini CLI",
      modelId: "gemini-2.5-flash",
      title: "S1 Burst Check",
      supportsLoadSession: true,
      createdAtMs: 1700000000000,
      updatedAtMs: 1700000005000,
      turnCount: 3,
    },
  ];

  const view = render(
    <AcpSessionControlsBar
      showHistoryTrigger
      availableModels={[
        { modelId: "gemini-2.5-flash", name: "Gemini 2.5 Flash" },
        { modelId: "gemini-2.5-pro", name: "Gemini 2.5 Pro", description: "Higher quality" },
      ]}
      currentModelId="gemini-2.5-flash"
      switchingModel={false}
      onSelectModel={(id) => {
        switchedModel = id;
      }}
      historyItems={history}
      historyLoading={false}
      resumingHistoryId={null}
      deletingHistoryId={null}
      onRefreshHistory={() => {
        refreshed += 1;
      }}
      onResumeHistory={(id) => {
        resumedId = id;
      }}
      onDeleteHistory={(id) => {
        deletedId = id;
      }}
      readOnlyNotice={{ reason: "adapter_no_load_session", adapterLabel: "Codex CLI" }}
      onStartNewAcpSession={() => {
        newSessionClicked = true;
      }}
    />,
  );

  // Read-only transcript banner + new session CTA
  assert.ok(view.getByTestId("acp-readonly-transcript-banner").textContent?.includes("Codex CLI"));
  fireEvent.click(view.getByTestId("acp-readonly-new-session-btn"));
  assert.equal(newSessionClicked, true);

  // Sub-model selector switch
  fireEvent.click(view.getByTestId("acp-submodel-trigger"));
  await waitFor(() => view.getByTestId("acp-submodel-popover"));
  fireEvent.click(view.getByTestId("acp-submodel-option-gemini-2.5-pro"));
  assert.equal(switchedModel, "gemini-2.5-pro");

  // History popover + inline delete confirm/cancel + resume
  fireEvent.click(view.getByTestId("acp-history-trigger"));
  await waitFor(() => view.getByTestId("acp-history-popover"));
  assert.equal(refreshed, 1);
  assert.ok(view.getByTestId("acp-history-row-acph-1").textContent?.includes("S1 Burst Check"));

  fireEvent.click(view.getByTestId("acp-history-delete-acph-1"));
  fireEvent.click(view.getByTestId("acp-history-delete-cancel-acph-1"));
  assert.equal(deletedId, null);

  fireEvent.click(view.getByTestId("acp-history-delete-acph-1"));
  fireEvent.click(view.getByTestId("acp-history-delete-confirm-acph-1"));
  assert.equal(deletedId, "acph-1");

  fireEvent.click(view.getByTestId("acp-history-resume-acph-1"));
  assert.equal(resumedId, "acph-1");
});
