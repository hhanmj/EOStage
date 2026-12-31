import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY } from "../../i18n";
import { setEgmsInvokerForTest } from "../../lib/egmsBridge";
import { ClmsEgmsCredentialCard } from "./ClmsEgmsCredentialCard";

const SYNTHETIC_MARKER = "SYNTHETIC_CLMS_PRIVATE_KEY_DO_NOT_ECHO";

afterEach(() => {
  cleanup();
  setEgmsInvokerForTest(null);
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
});

describe("ClmsEgmsCredentialCard", () => {
  it("loads presence-only status, saves pasted JSON, clears buffer immediately, and never echoes key text", async () => {
    let stored = false;
    const savedPayloads: string[] = [];

    setEgmsInvokerForTest(async <T,>(command: string, args?: Record<string, unknown>) => {
      if (command === "egms_credential_status") {
        return {
          status: stored ? "set" : "none",
          configured: stored,
          keyring_service: "eostage.clms.egms",
        } as T;
      }
      if (command === "egms_credential_save") {
        savedPayloads.push(String(args?.rawJson ?? ""));
        stored = true;
        return {
          status: "set",
          configured: true,
          keyring_service: "eostage.clms.egms",
        } as T;
      }
      if (command === "egms_credential_clear") {
        stored = false;
        return {
          status: "none",
          configured: false,
          keyring_service: "eostage.clms.egms",
        } as T;
      }
      throw new Error(`unexpected command ${command}`);
    });

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <ClmsEgmsCredentialCard />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Not Configured");
    });

    const syntheticJson = JSON.stringify({
      client_id: "synthetic-client",
      user_id: "synthetic-user",
      token_uri: "https://land.copernicus.eu/@@oauth2-token",
      private_key: SYNTHETIC_MARKER,
    });

    const textarea = view.getByTestId("clms-egms-token-input") as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: syntheticJson } });
    fireEvent.click(view.getByTestId("clms-egms-save-btn"));

    await waitFor(() => {
      assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Ready");
    });

    assert.equal(savedPayloads.length, 1);
    assert.equal(textarea.value, "");
    assert.ok(
      !view.container.innerHTML.includes(SYNTHETIC_MARKER),
      "raw private key marker must never appear in rendered DOM",
    );

    // Clear with confirmation dialog
    fireEvent.click(view.getByTestId("clms-egms-clear-btn"));
    const confirmDialog = await waitFor(() => view.getByTestId("clms-egms-clear-confirm"));
    const confirmBtn = confirmDialog.querySelectorAll("button")[1] as HTMLButtonElement;
    fireEvent.click(confirmBtn);

    await waitFor(() => {
      assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Not Configured");
    });
  });

  it("clears the input buffer and hides private key text even when save fails", async () => {
    setEgmsInvokerForTest(async <T,>(command: string) => {
      if (command === "egms_credential_status") {
        return {
          status: "none",
          configured: false,
          keyring_service: "eostage.clms.egms",
        } as T;
      }
      if (command === "egms_credential_save") {
        throw new Error(`-----BEGIN PRIVATE KEY-----${SYNTHETIC_MARKER}`);
      }
      throw new Error(`unexpected ${command}`);
    });

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <ClmsEgmsCredentialCard />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Not Configured");
    });

    const textarea = view.getByTestId("clms-egms-token-input") as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: `{"private_key":"${SYNTHETIC_MARKER}"}` } });
    fireEvent.click(view.getByTestId("clms-egms-save-btn"));

    await waitFor(() => {
      assert.ok(view.getByTestId("clms-egms-feedback").textContent?.trim());
    });

    assert.equal(textarea.value, "");
    assert.ok(!view.container.innerHTML.includes(SYNTHETIC_MARKER));
  });

  it("imports a local .jwt file and saves without retaining raw content in DOM", async () => {
    let savedCount = 0;
    setEgmsInvokerForTest(async <T,>(command: string) => {
      if (command === "egms_credential_status") {
        return {
          status: "none",
          configured: false,
          keyring_service: "eostage.clms.egms",
        } as T;
      }
      if (command === "egms_credential_save") {
        savedCount += 1;
        return {
          status: "set",
          configured: true,
          keyring_service: "eostage.clms.egms",
        } as T;
      }
      throw new Error(`unexpected ${command}`);
    });

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <ClmsEgmsCredentialCard />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Not Configured");
    });

    const fileInput = view.getByTestId("clms-egms-file-input") as HTMLInputElement;
    const mockFile = new File(
      [JSON.stringify({ private_key: SYNTHETIC_MARKER })],
      "synthetic-token.jwt",
      { type: "application/json" },
    );
    Object.defineProperty(fileInput, "files", { value: [mockFile], configurable: true });
    fireEvent.change(fileInput);

    await waitFor(() => {
      assert.equal(savedCount, 1);
      assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Ready");
    });

    assert.ok(!view.container.innerHTML.includes(SYNTHETIC_MARKER));
    const link = view.getByTestId("clms-egms-portal-link") as HTMLAnchorElement;
    assert.ok(link.href.startsWith("https://land.copernicus.eu/"));
  });
});
