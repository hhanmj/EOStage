import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY } from "../../i18n";
import {
  WEATHER_CREDENTIALS_CHANGED_EVENT,
  setWeatherInvokerForTest,
} from "../../shell/api/weather";
import { CdsApiKeyCredentialCard } from "./CdsApiKeyCredentialCard";
import { AccountsSettingsTab } from "../../shell/components/settings/AccountsSettingsTab";

const SYNTHETIC_CDS_KEY = "SYNTHETIC_CDS_API_KEY_NEVER_ECHO";

function makeStatus(cds: string) {
  return {
    ok: true,
    cdse: "none",
    usgs: "none",
    earthdata: "none",
    earthdata_input: {},
    bhoonidhi: "none",
    opentopography: "none",
    gacos: "none",
    cds,
  };
}

afterEach(() => {
  cleanup();
  setWeatherInvokerForTest(null);
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
});

describe("CdsApiKeyCredentialCard", () => {
  it("loads presence-only status, clears draft immediately on dispatch, locks Clear during Save, and emits credentials-changed", async () => {
    let cdsSource = "none";
    const receivedKeys: string[] = [];
    const changedEvents: unknown[] = [];
    const onChanged = (e: Event) => {
      changedEvents.push((e as CustomEvent).detail);
    };
    window.addEventListener(WEATHER_CREDENTIALS_CHANGED_EVENT, onChanged);

    let resolveSave: (() => void) | null = null;
    setWeatherInvokerForTest(async <T,>(command: string, args?: Record<string, unknown>) => {
      if (command === "credential_status") {
        return makeStatus(cdsSource) as T;
      }
      if (command === "credential_save_cds_key") {
        receivedKeys.push(String(args?.apiKey ?? ""));
        await new Promise<void>((resolve) => {
          resolveSave = resolve;
        });
        cdsSource = "keychain";
        return { ok: true, removed: false, status: makeStatus(cdsSource) } as T;
      }
      if (command === "credential_clear_cds_key") {
        cdsSource = "none";
        return { ok: true, removed: true, status: makeStatus(cdsSource) } as T;
      }
      throw new Error(`unexpected command ${command}`);
    });

    try {
      window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
      const view = render(
        <I18nProvider>
          <CdsApiKeyCredentialCard />
        </I18nProvider>,
      );

      await waitFor(() => {
        assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "Not Configured");
      });

      const input = view.getByTestId("cds-api-key-input") as HTMLInputElement;
      assert.equal(input.type, "password");
      fireEvent.change(input, { target: { value: SYNTHETIC_CDS_KEY } });
      fireEvent.click(view.getByTestId("cds-api-save-btn"));

      await waitFor(() => {
        assert.equal(input.value, "");
        assert.equal(receivedKeys.length, 1);
      });
      assert.equal(receivedKeys[0], SYNTHETIC_CDS_KEY);
      assert.equal((view.getByTestId("cds-api-clear-btn") as HTMLButtonElement).disabled, true);
      assert.ok(!view.container.innerHTML.includes(SYNTHETIC_CDS_KEY));

      resolveSave?.();
      await waitFor(() => {
        assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "Keychain");
      });

      fireEvent.click(view.getByTestId("cds-api-clear-btn"));
      const confirmDialog = await waitFor(() => view.getByTestId("cds-api-clear-confirm"));
      fireEvent.click(confirmDialog.querySelectorAll("button")[1] as HTMLButtonElement);

      await waitFor(() => {
        assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "Not Configured");
      });
      assert.deepEqual(changedEvents, [{ accountId: "cds" }, { accountId: "cds" }]);
    } finally {
      window.removeEventListener(WEATHER_CREDENTIALS_CHANGED_EVENT, onChanged);
    }
  });

  it("rejects control characters before trim and never shows success when post-save status is unavailable", async () => {
    let saveCalls = 0;
    setWeatherInvokerForTest(async <T,>(command: string) => {
      if (command === "credential_status") return makeStatus("none") as T;
      if (command === "credential_save_cds_key") {
        saveCalls += 1;
        return { ok: true, removed: false, status: makeStatus("unavailable") } as T;
      }
      throw new Error(`unexpected ${command}`);
    });

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <CdsApiKeyCredentialCard />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "Not Configured");
    });

    const input = view.getByTestId("cds-api-key-input") as HTMLInputElement;
    // White-space control char caught before trim
    fireEvent.change(input, { target: { value: "bad key with spaces" } });
    fireEvent.click(view.getByTestId("cds-api-save-btn"));
    await waitFor(() => {
      assert.equal(view.getByTestId("cds-api-feedback").getAttribute("role"), "alert");
    });
    assert.equal(saveCalls, 0);
    assert.equal(input.value, "");

    // Save returning unavailable MUST NOT render success
    fireEvent.change(input, { target: { value: SYNTHETIC_CDS_KEY } });
    fireEvent.click(view.getByTestId("cds-api-save-btn"));
    await waitFor(() => {
      assert.equal(saveCalls, 1);
      assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "Unavailable");
      assert.equal(view.getByTestId("cds-api-feedback").getAttribute("role"), "alert");
    });
    assert.ok(!view.container.innerHTML.includes(SYNTHETIC_CDS_KEY));
  });

  it("mounts cleanly in AccountsSettingsTab without unsolicited alert or breaking [id^='account-card-']", async () => {
    setWeatherInvokerForTest(null);
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <AccountsSettingsTab />
      </I18nProvider>,
    );

    const card = await waitFor(() =>
      view.container.querySelector("#cds-api-settings-card") as HTMLElement,
    );
    assert.ok(card);
    assert.equal(card.querySelector('[role="alert"]'), null);
    assert.equal(card.getAttribute("data-cds-credential-status"), "none");
    const accountIds = Array.from(view.container.querySelectorAll("[id^='account-card-']")).map(
      (el) => el.id,
    );
    assert.ok(!accountIds.includes("cds-api-settings-card"));
  });
});
