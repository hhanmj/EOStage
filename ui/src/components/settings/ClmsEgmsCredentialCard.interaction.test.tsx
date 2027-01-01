import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY } from "../../i18n";
import {
  CLMS_EGMS_KEYRING_SERVICE,
  EGMS_CREDENTIALS_CHANGED_EVENT,
  MAX_CLMS_SERVICE_KEY_BYTES,
  setEgmsInvokerForTest,
} from "../../lib/egmsBridge";
import { ClmsEgmsCredentialCard } from "./ClmsEgmsCredentialCard";
import { AccountsSettingsTab } from "../../shell/components/settings/AccountsSettingsTab";

const SYNTHETIC_MARKER = "SYNTHETIC_CLMS_PRIVATE_KEY_DO_NOT_ECHO";

function makeSyntheticKeyJson(marker = SYNTHETIC_MARKER): string {
  return JSON.stringify({
    client_id: "synthetic-client",
    user_id: "synthetic-user",
    token_uri: "https://land.copernicus.eu/@@oauth2-token",
    private_key: marker,
  });
}

afterEach(() => {
  cleanup();
  setEgmsInvokerForTest(null);
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
});

describe("ClmsEgmsCredentialCard", () => {
  it("loads status, clears buffer immediately on save dispatch, emits credentials-changed, and confirms clear", async () => {
    let stored = false;
    const savedPayloads: string[] = [];
    const changedEvents: unknown[] = [];
    const onChanged = (e: Event) => {
      changedEvents.push((e as CustomEvent).detail);
    };
    window.addEventListener(EGMS_CREDENTIALS_CHANGED_EVENT, onChanged);

    let resolveSave: (() => void) | null = null;
    setEgmsInvokerForTest(async <T,>(command: string, args?: Record<string, unknown>) => {
      if (command === "egms_credential_status") {
        return {
          status: stored ? "set" : "none",
          configured: stored,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
        } as T;
      }
      if (command === "egms_credential_save") {
        savedPayloads.push(String(args?.rawJson ?? ""));
        await new Promise<void>((resolve) => {
          resolveSave = resolve;
        });
        stored = true;
        return {
          status: "set",
          configured: true,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
        } as T;
      }
      if (command === "egms_credential_clear") {
        stored = false;
        return {
          status: "none",
          configured: false,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
        } as T;
      }
      throw new Error(`unexpected command ${command}`);
    });

    try {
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
      fireEvent.change(textarea, { target: { value: makeSyntheticKeyJson() } });
      fireEvent.click(view.getByTestId("clms-egms-save-btn"));

      // Textarea MUST be cleared immediately on dispatch while save IPC is still pending,
      // and Clear button MUST be disabled while Save IPC is in flight.
      await waitFor(() => {
        assert.equal(textarea.value, "");
        assert.equal(savedPayloads.length, 1);
      });
      assert.equal((view.getByTestId("clms-egms-clear-btn") as HTMLButtonElement).disabled, true);
      assert.ok(!view.container.innerHTML.includes(SYNTHETIC_MARKER));

      resolveSave?.();
      await waitFor(() => {
        assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Ready");
      });

      // Clear with confirmation dialog
      fireEvent.click(view.getByTestId("clms-egms-clear-btn"));
      const confirmDialog = await waitFor(() => view.getByTestId("clms-egms-clear-confirm"));
      const confirmBtn = confirmDialog.querySelectorAll("button")[1] as HTMLButtonElement;
      fireEvent.click(confirmBtn);

      await waitFor(() => {
        assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Not Configured");
      });
      assert.equal(changedEvents.length, 2);
      assert.deepEqual(changedEvents[0], { accountId: "clms_egms" });
      assert.deepEqual(changedEvents[1], { accountId: "clms_egms" });
    } finally {
      window.removeEventListener(EGMS_CREDENTIALS_CHANGED_EVENT, onChanged);
    }
  });

  it("rejects oversized file BEFORE reading text, rejects oversized paste, and handles unavailable post-save status", async () => {
    let saveCalls = 0;
    setEgmsInvokerForTest(async <T,>(command: string) => {
      if (command === "egms_credential_status") {
        return {
          status: "none",
          configured: false,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
        } as T;
      }
      if (command === "egms_credential_save") {
        saveCalls += 1;
        return {
          status: "unavailable",
          configured: false,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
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

    // 1. Oversized file MUST fail before file.text() is called
    let fileTextCalled = false;
    const oversizedFile = {
      name: "huge.jwt",
      size: MAX_CLMS_SERVICE_KEY_BYTES + 1,
      text: async () => {
        fileTextCalled = true;
        return makeSyntheticKeyJson();
      },
    } as unknown as File;
    const fileInput = view.getByTestId("clms-egms-file-input") as HTMLInputElement;
    Object.defineProperty(fileInput, "files", { value: [oversizedFile], configurable: true });
    fireEvent.change(fileInput);

    await waitFor(() => {
      assert.ok(view.getByTestId("clms-egms-feedback").textContent?.includes("128 KB"));
    });
    assert.equal(fileTextCalled, false);
    assert.equal(saveCalls, 0);

    // 2. Oversized paste rejected before IPC
    const textarea = view.getByTestId("clms-egms-token-input") as HTMLTextAreaElement;
    fireEvent.change(textarea, {
      target: { value: makeSyntheticKeyJson("x".repeat(MAX_CLMS_SERVICE_KEY_BYTES + 20)) },
    });
    fireEvent.click(view.getByTestId("clms-egms-save-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("clms-egms-feedback").textContent?.includes("128 KB"));
    });
    assert.equal(saveCalls, 0);
    assert.equal(textarea.value, "");

    // 3. Valid save returning status="unavailable" must NOT display success
    fireEvent.change(textarea, { target: { value: makeSyntheticKeyJson() } });
    fireEvent.click(view.getByTestId("clms-egms-save-btn"));
    await waitFor(() => {
      assert.equal(saveCalls, 1);
      assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Unavailable");
      assert.equal(view.getByTestId("clms-egms-feedback").getAttribute("role"), "alert");
    });
  });

  it("cancels deferred file import when Clear is confirmed so stale import never saves", async () => {
    let saveCalls = 0;
    setEgmsInvokerForTest(async <T,>(command: string) => {
      if (command === "egms_credential_status") {
        return {
          status: "set",
          configured: true,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
        } as T;
      }
      if (command === "egms_credential_clear") {
        return {
          status: "none",
          configured: false,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
        } as T;
      }
      if (command === "egms_credential_save") {
        saveCalls += 1;
        return {
          status: "set",
          configured: true,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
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
      assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Ready");
    });

    let resolveFileText: ((val: string) => void) | null = null;
    const deferredFile = {
      name: "deferred.jwt",
      size: 256,
      text: () =>
        new Promise<string>((resolve) => {
          resolveFileText = resolve;
        }),
    } as unknown as File;
    const fileInput = view.getByTestId("clms-egms-file-input") as HTMLInputElement;
    Object.defineProperty(fileInput, "files", { value: [deferredFile], configurable: true });
    fireEvent.change(fileInput);

    // User clicks Clear while file.text() is still pending
    fireEvent.click(view.getByTestId("clms-egms-clear-btn"));
    const confirmDialog = await waitFor(() => view.getByTestId("clms-egms-clear-confirm"));
    const confirmBtn = confirmDialog.querySelectorAll("button")[1] as HTMLButtonElement;
    fireEvent.click(confirmBtn);

    await waitFor(() => {
      assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Not Configured");
    });

    // Now resolve deferred file read; stale import MUST NOT call egms_credential_save
    resolveFileText?.(makeSyntheticKeyJson());
    await new Promise((r) => setTimeout(r, 25));
    assert.equal(saveCalls, 0);
  });

  it("localizes DL004/CREDENTIAL_STORE_UNAVAILABLE and never leaks PEM text", async () => {
    setEgmsInvokerForTest(async <T,>(command: string) => {
      if (command === "egms_credential_status") {
        return {
          status: "none",
          configured: false,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
        } as T;
      }
      if (command === "egms_credential_save") {
        throw new Error(`CREDENTIAL_STORE_UNAVAILABLE -----BEGIN PRIVATE KEY-----${SYNTHETIC_MARKER}`);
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
    fireEvent.change(textarea, { target: { value: makeSyntheticKeyJson() } });
    fireEvent.click(view.getByTestId("clms-egms-save-btn"));

    await waitFor(() => {
      assert.ok(view.getByTestId("clms-egms-feedback").textContent?.includes("keyring"));
    });
    assert.equal(textarea.value, "");
    assert.ok(!view.container.innerHTML.includes(SYNTHETIC_MARKER));
  });

  it("mounts cleanly inside AccountsSettingsTab Section 1 without unsolicited alert outside Tauri", async () => {
    setEgmsInvokerForTest(null);
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <AccountsSettingsTab />
      </I18nProvider>,
    );

    const card = await waitFor(() =>
      view.container.querySelector("#clms-egms-settings-card") as HTMLElement,
    );
    assert.ok(card, "expected #clms-egms-settings-card mounted in AccountsSettingsTab");
    assert.equal(card.querySelector('[role="alert"]'), null);
    assert.equal(card.getAttribute("data-egms-credential-status"), "none");
    const portalLink = view.getByTestId("clms-egms-portal-link");
    assert.ok(!portalLink.className.includes("text-primary"));
    assert.ok(portalLink.className.includes("text-sp-text"));
    assert.ok(portalLink.className.includes("underline"));
    const statusBadge = view.getByTestId("clms-egms-status-badge");
    const headerRow = statusBadge.parentElement;
    assert.ok(headerRow !== null);
    assert.equal(headerRow!.className.includes("flex-wrap"), false);
    assert.ok(statusBadge.className.includes("shrink-0"));
    assert.ok(headerRow!.firstElementChild?.className.includes("flex-1"));
  });

  it("shows an error instead of cleared-success when clear returns status still set or unavailable", async () => {
    setEgmsInvokerForTest(async <T,>(command: string) => {
      if (command === "egms_credential_status") {
        return {
          status: "set",
          configured: true,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
        } as T;
      }
      if (command === "egms_credential_clear") {
        return {
          status: "set",
          configured: true,
          keyring_service: CLMS_EGMS_KEYRING_SERVICE,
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
      assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Ready");
    });

    fireEvent.click(view.getByTestId("clms-egms-clear-btn"));
    const confirmDialog = await waitFor(() => view.getByTestId("clms-egms-clear-confirm"));
    fireEvent.click(confirmDialog.querySelectorAll("button")[1] as HTMLButtonElement);

    await waitFor(() => {
      assert.equal(view.getByTestId("clms-egms-feedback").getAttribute("role"), "alert");
      assert.equal(view.getByTestId("clms-egms-status-badge").textContent?.trim(), "Ready");
    });
  });
});
