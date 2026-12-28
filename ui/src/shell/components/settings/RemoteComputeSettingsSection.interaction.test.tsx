import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { RemoteComputeSettingsSection } from "@/components/settings/RemoteComputeSettingsSection";
import { SettingsModal } from "@/components/SettingsModal";
import {
  setRemoteComputeTestAdapterForTests,
  type RemotePreflightResponse,
  type RemoteSshProfileRecord,
} from "@/shell/api/remoteCompute";

test.afterEach(() => {
  cleanup();
  setRemoteComputeTestAdapterForTests(null);
});

function makeProfile(overrides?: Partial<RemoteSshProfileRecord>): RemoteSshProfileRecord {
  return {
    profile_id: "hpc-alpha",
    display_name: "Alpha HPC",
    host: "login.alpha.edu",
    port: 22,
    user: "insar",
    auth: { mode: "ssh_agent" },
    host_key_policy: "strict_yes",
    known_hosts_file: null,
    proxy_jump: null,
    default_zone_r_root: "/data/sar",
    default_zone_w_root: "/scratch/insar",
    default_partition: "compute",
    default_account: "geo-01",
    connect_timeout_secs: 15,
    ...overrides,
  };
}

function makePreflightResponse(passed: boolean): RemotePreflightResponse {
  return {
    preflight: {
      engine: "isce2_tops_stack",
      passed,
      engine_version: passed ? "isce2-2.6.3" : null,
      detected_binaries: passed ? { topsApp: "/opt/isce2/topsApp.py" } : {},
      gpu_available: false,
      gpu_model: null,
      zone_r_readonly_verified: passed,
      zone_w_free_gb: passed ? 420 : 0,
      license_status: "not_required",
      warnings: [],
      blockers: passed ? [] : ["slurm partition unreachable"],
    },
    plan: {
      engine: "isce2_tops_stack",
      plan_digest_sha256: "abc123def4567890",
      entry_sbatch_path: "/scratch/insar/run.sbatch",
      files_to_upload: [],
      slurm_submit_argv: ["sbatch", "/scratch/insar/run.sbatch"],
      stage_chain_count: 2,
      estimated_disk_gb: 35,
      empirical_guardrails_applied: ["tops_esd_overlap_check"],
      warnings: [],
    },
  };
}

test("RemoteComputeSettingsSection: empty state shows create form directly, enforces zero plaintext secret inputs, and supports Profile CRUD + active-job force delete", async () => {
  let store: RemoteSshProfileRecord[] = [];
  const deleteCalls: Array<{ id: string; force: boolean }> = [];

  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [...store],
    upsertProfile: async (profile) => {
      const idx = store.findIndex((p) => p.profile_id === profile.profile_id);
      if (idx >= 0) {
        store[idx] = profile;
      } else {
        store = [...store, profile];
      }
      return profile;
    },
    deleteProfile: async (profileId, force = false) => {
      deleteCalls.push({ id: profileId, force });
      if (!force) {
        throw new Error("ERR_PROFILE_HAS_ACTIVE_JOBS: 1 active SLURM job");
      }
      store = store.filter((p) => p.profile_id !== profileId);
      return true;
    },
  });

  const view = render(<RemoteComputeSettingsSection />);

  // Empty state renders create form directly on the right without dead whitespace
  const form = await waitFor(() => view.getByTestId("remote-profile-form"));
  assert.ok(form);

  // Hard Redline #2: zero plaintext password / passphrase / private_key inputs
  assert.equal(form.querySelectorAll('input[type="password"]').length, 0);
  const allInputs = Array.from(form.querySelectorAll("input, textarea"));
  for (const el of allInputs) {
    const sig = `${el.getAttribute("name") ?? ""} ${el.getAttribute("placeholder") ?? ""} ${el.getAttribute("aria-label") ?? ""}`.toLowerCase();
    assert.equal(/password|passphrase|private_key|secret/.test(sig), false);
  }

  // Hard Redline #4: primary button uses .eo-settings-btn-primary and never bg-blue-600
  const saveBtn = view.getByTestId("remote-profile-save-btn");
  assert.equal(saveBtn.className.includes("eo-settings-btn-primary"), true);
  assert.equal(saveBtn.className.includes("bg-blue-600"), false);

  // Create a new profile
  fireEvent.change(form.querySelector("#rc-display-name")!,
    { target: { value: "Cluster One" } },
  );
  fireEvent.change(form.querySelector("#rc-host")!,
    { target: { value: "hpc1.example.org" } },
  );
  fireEvent.change(form.querySelector("#rc-user")!,
    { target: { value: "alice" } },
  );
  fireEvent.click(saveBtn);

  await waitFor(() => assert.equal(store.length, 1));
  assert.equal(store[0].host, "hpc1.example.org");
  assert.equal(store[0].auth.mode, "ssh_agent");

  // Delete triggers ERR_PROFILE_HAS_ACTIVE_JOBS -> inline force-delete confirm
  fireEvent.click(view.getByTestId("remote-profile-delete-btn"));
  const forceConfirmBtn = await waitFor(() =>
    view.getByTestId("remote-profile-force-delete-confirm-btn"),
  );
  assert.equal(deleteCalls.length, 1);
  assert.equal(deleteCalls[0].force, false);

  fireEvent.click(forceConfirmBtn);
  await waitFor(() => assert.equal(store.length, 0));
  assert.equal(deleteCalls.length, 2);
  assert.equal(deleteCalls[1].force, true);
});

test("RemoteComputeSettingsSection: zero-write preflight updates SSH/SLURM/Engine traffic lights", async () => {
  const profile = makeProfile();
  let nextPass = true;

  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [profile],
    preflight: async () => makePreflightResponse(nextPass),
  });

  const view = render(<RemoteComputeSettingsSection />);
  await waitFor(() => view.getByTestId(`remote-profile-item-${profile.profile_id}`));

  // Initially idle
  assert.equal(view.getByTestId("remote-preflight-dot-ssh").getAttribute("data-status"), "idle");
  assert.equal(view.getByTestId("remote-preflight-dot-slurm").getAttribute("data-status"), "idle");
  assert.equal(view.getByTestId("remote-preflight-dot-engine").getAttribute("data-status"), "idle");

  // Pass preflight -> all 3 lights turn ok
  fireEvent.click(view.getByTestId("remote-preflight-test-btn"));
  await waitFor(() =>
    assert.equal(view.getByTestId("remote-preflight-dot-ssh").getAttribute("data-status"), "ok"),
  );
  assert.equal(view.getByTestId("remote-preflight-dot-slurm").getAttribute("data-status"), "ok");
  assert.equal(view.getByTestId("remote-preflight-dot-engine").getAttribute("data-status"), "ok");

  // Failed preflight -> lights turn error
  nextPass = false;
  fireEvent.click(view.getByTestId("remote-preflight-test-btn"));
  await waitFor(() =>
    assert.equal(view.getByTestId("remote-preflight-dot-slurm").getAttribute("data-status"), "error"),
  );
  assert.equal(view.getByTestId("remote-preflight-dot-engine").getAttribute("data-status"), "error");
});

test("SettingsModal exposes remote_compute navigation item and mounts RemoteComputeSettingsSection", async () => {
  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [],
  });

  const view = render(
    <SettingsModal open onClose={() => undefined} initialCategory="appearance" />,
  );

  const navBtn = view.getByTestId("settings-nav-remote_compute");
  fireEvent.click(navBtn);

  const section = await waitFor(() => view.getByTestId("remote-compute-settings-section"));
  assert.ok(section);
});
