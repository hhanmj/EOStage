import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { RemoteComputeSettingsSection } from "@/components/settings/RemoteComputeSettingsSection";
import { SettingsModal } from "@/components/SettingsModal";
import {
  extractRemoteComputeError,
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

function makePreflightResponse(
  passed: boolean,
  overrides?: Partial<RemotePreflightResponse["preflight"]>,
): RemotePreflightResponse {
  return {
    preflight: {
      engine: "isce2_tops_stack",
      passed,
      engine_version: passed ? "isce2-2.6.3" : null,
      detected_binaries: passed
        ? { "stackSentinel.py": "/opt/isce2/stackSentinel.py", snaphu: "/usr/bin/snaphu" }
        : {},
      gpu_available: false,
      gpu_model: null,
      zone_r_readonly_verified: passed,
      zone_w_free_gb: passed ? 420 : 0,
      license_status: "not_required",
      warnings: [],
      blockers: passed ? [] : ["slurm partition unreachable"],
      ...overrides,
    },
    plan: {
      engine: "isce2_tops_stack",
      plan_digest_sha256: "abc123def4567890",
      entry_sbatch_path: "/scratch/insar/run.sbatch",
      files_to_upload: [
        {
          remote_abs_path: "/scratch/insar/run.sbatch",
          content: "#!/bin/bash\nsrun topsApp.py\n",
          posix_mode: 0o755,
          sha256: "deadbeef00112233",
        },
      ],
      slurm_submit_argv: ["sbatch", "/scratch/insar/run.sbatch"],
      stage_chain_count: 2,
      estimated_disk_gb: 35,
      empirical_guardrails_applied: ["tops_esd_overlap_check"],
      warnings: [],
    },
  };
}

test("extractRemoteComputeError parses structured Tauri ShellError objects without [object Object]", () => {
  const parsed = extractRemoteComputeError({
    code: "ERR_PROFILE_HAS_ACTIVE_JOBS",
    message_key: "remote_compute.error",
    context: "Profile hpc-alpha still has 2 active SLURM jobs",
  });
  assert.equal(parsed.code, "ERR_PROFILE_HAS_ACTIVE_JOBS");
  assert.equal(parsed.message.includes("[object Object]"), false);
  assert.match(parsed.message, /ERR_PROFILE_HAS_ACTIVE_JOBS/);
  assert.match(parsed.message, /2 active SLURM jobs/);
});

test("RemoteComputeSettingsSection: empty state shows create form directly, enforces zero plaintext secret inputs, and handles real Tauri ShellError for active-job force delete", async () => {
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
        // Real Tauri ShellError plain JSON object (not an Error instance)
        throw {
          code: "ERR_PROFILE_HAS_ACTIVE_JOBS",
          message_key: "remote_compute.error",
          context: "Profile has 1 active SLURM job",
        };
      }
      store = store.filter((p) => p.profile_id !== profileId);
      return true;
    },
  });

  const view = render(<RemoteComputeSettingsSection />);

  const form = await waitFor(() => view.getByTestId("remote-profile-form"));
  assert.ok(form);
  // Empty state already renders the creation form -> redundant "+ 新建集群" header button is hidden
  assert.equal(view.queryByRole("button", { name: /新建集群|New Cluster/i }), null);

  // Zero plaintext password / passphrase / private_key inputs
  assert.equal(form.querySelectorAll('input[type="password"]').length, 0);
  const allInputs = Array.from(form.querySelectorAll("input, textarea"));
  for (const el of allInputs) {
    const sig = `${el.getAttribute("name") ?? ""} ${el.getAttribute("placeholder") ?? ""} ${el.getAttribute("aria-label") ?? ""}`.toLowerCase();
    assert.equal(/password|passphrase|private_key|secret/.test(sig), false);
  }

  // Primary button uses .eo-settings-btn-primary and never bg-blue-600
  const saveBtn = view.getByTestId("remote-profile-save-btn");
  assert.equal(saveBtn.className.includes("eo-settings-btn-primary"), true);
  assert.equal(saveBtn.className.includes("bg-blue-600"), false);

  // Create a new profile with timeout > 120 to verify clamping to 120
  fireEvent.change(form.querySelector("#rc-display-name")!, {
    target: { value: "Cluster One" },
  });
  fireEvent.change(form.querySelector("#rc-host")!, {
    target: { value: "hpc1.example.org" },
  });
  fireEvent.change(form.querySelector("#rc-user")!, {
    target: { value: "alice" },
  });
  const timeoutInput = form.querySelector("#rc-timeout") as HTMLInputElement;
  assert.equal(timeoutInput.max, "120");
  fireEvent.change(timeoutInput, {
    target: { value: "180" },
  });
  // Submit form directly to verify JS-side clamping to 120 in addition to HTML max=120
  fireEvent.submit(form);

  await waitFor(() => assert.equal(store.length, 1));
  assert.equal(store[0].host, "hpc1.example.org");
  assert.equal(store[0].auth.mode, "ssh_agent");
  assert.equal(store[0].connect_timeout_secs, 120);

  // Delete throws structured ShellError -> inline force-delete confirm appears
  fireEvent.click(view.getByTestId("remote-profile-delete-btn"));
  const forceConfirmBtn = await waitFor(() =>
    view.getByTestId("remote-profile-force-delete-confirm-btn"),
  );
  assert.equal(deleteCalls.length, 1);
  assert.equal(deleteCalls[0].force, false);
  assert.equal((view.container.textContent || "").includes("[object Object]"), false);

  fireEvent.click(forceConfirmBtn);
  await waitFor(() => assert.equal(store.length, 0));
  assert.equal(deleteCalls.length, 2);
  assert.equal(deleteCalls[1].force, true);
});

test("RemoteComputeSettingsSection: blocks tilde, parent traversal, and inline PEM keys in identity_file", async () => {
  const savedProfiles: RemoteSshProfileRecord[] = [];
  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [...savedProfiles],
    upsertProfile: async (profile) => {
      savedProfiles.push(profile);
      return profile;
    },
  });

  const view = render(<RemoteComputeSettingsSection />);
  const form = await waitFor(() => view.getByTestId("remote-profile-form"));

  fireEvent.change(form.querySelector("#rc-display-name")!, {
    target: { value: "Key Cluster" },
  });
  fireEvent.change(form.querySelector("#rc-host")!, {
    target: { value: "key.hpc.edu" },
  });
  fireEvent.change(form.querySelector("#rc-user")!, {
    target: { value: "bob" },
  });

  const radios = form.querySelectorAll('input[name="rc-auth-mode"]');
  fireEvent.click(radios[1]);

  const idInput = await waitFor(() => form.querySelector("#rc-identity-file") as HTMLInputElement);
  const saveBtn = view.getByTestId("remote-profile-save-btn");

  // 1. Tilde path rejected
  fireEvent.change(idInput, { target: { value: "~/.ssh/id_ed25519" } });
  fireEvent.click(saveBtn);
  await waitFor(() => view.getByTestId("remote-profile-notice"));
  assert.equal(savedProfiles.length, 0);

  // 2. Parent traversal rejected
  fireEvent.change(idInput, { target: { value: "/Users/bob/../alice/.ssh/id_ed25519" } });
  fireEvent.click(saveBtn);
  await waitFor(() => view.getByTestId("remote-profile-notice"));
  assert.equal(savedProfiles.length, 0);

  // 3. Inline PEM private key rejected
  fireEvent.change(idInput, { target: { value: "-----BEGIN OPENSSH PRIVATE KEY-----" } });
  fireEvent.click(saveBtn);
  await waitFor(() => view.getByTestId("remote-profile-notice"));
  assert.equal(savedProfiles.length, 0);

  // 4. Valid absolute path accepted
  fireEvent.change(idInput, { target: { value: "/Users/bob/.ssh/id_ed25519" } });
  fireEvent.click(saveBtn);
  await waitFor(() => assert.equal(savedProfiles.length, 1));
  assert.equal(
    savedProfiles[0].auth.mode === "identity_file" ? savedProfiles[0].auth.identity_file : "",
    "/Users/bob/.ssh/id_ed25519",
  );
});

test("RemoteComputeSettingsSection: zero-write preflight updates SSH/SLURM/Engine lights accurately with realistic backend payload and derives isce2_tops_stack aux/orbit dirs", async () => {
  const profile = makeProfile();
  let nextResp: RemotePreflightResponse = makePreflightResponse(true);
  const capturedSpecs: Array<{ zone_r_aux_dir?: string | null; zone_r_orbit_dir?: string | null }> = [];

  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [profile],
    preflight: async (spec) => {
      capturedSpecs.push({
        zone_r_aux_dir: spec.zone_r_aux_dir,
        zone_r_orbit_dir: spec.zone_r_orbit_dir,
      });
      return nextResp;
    },
  });

  const view = render(<RemoteComputeSettingsSection />);
  await waitFor(() => view.getByTestId(`remote-profile-item-${profile.profile_id}`));
  // Non-empty profile list with selected profile shows "+ 新建集群" button, and clicking it hides the redundant button while blank form is open
  const newBtn = view.getByRole("button", { name: /新建集群|New Cluster/i });
  fireEvent.click(newBtn);
  assert.equal(view.queryByRole("button", { name: /新建集群|New Cluster/i }), null);
  fireEvent.click(view.getByTestId(`remote-profile-item-${profile.profile_id}`));
  assert.ok(view.queryByRole("button", { name: /新建集群|New Cluster/i }));

  // Engine probe selector shows localized display name rather than raw enum id
  const probeSelect = view.getByTestId("remote-probe-engine-select") as HTMLSelectElement;
  const firstOptText = probeSelect.options[0]?.textContent || "";
  assert.notEqual(firstOptText.trim(), "isce2_tops_stack");

  // Initially idle
  assert.equal(view.getByTestId("remote-preflight-dot-ssh").getAttribute("data-status"), "idle");
  assert.equal(view.getByTestId("remote-preflight-dot-slurm").getAttribute("data-status"), "idle");
  assert.equal(view.getByTestId("remote-preflight-dot-engine").getAttribute("data-status"), "idle");

  // 1. passed: true with realistic detected_binaries (no fake sbatch/squeue) + plan.slurm_submit_argv[0] === "sbatch" -> all 3 ok
  fireEvent.click(view.getByTestId("remote-preflight-test-btn"));
  await waitFor(() =>
    assert.equal(view.getByTestId("remote-preflight-dot-ssh").getAttribute("data-status"), "ok"),
  );
  assert.equal(view.getByTestId("remote-preflight-dot-slurm").getAttribute("data-status"), "ok");
  assert.equal(view.getByTestId("remote-preflight-dot-engine").getAttribute("data-status"), "ok");
  assert.equal(capturedSpecs[0]?.zone_r_aux_dir, "/data/sar/aux");
  assert.equal(capturedSpecs[0]?.zone_r_orbit_dir, "/data/sar/orbits");

  // 2. Non-SLURM blocker (passed: false) -> SLURM light is warn (no false green, no false red), Engine is error
  nextResp = makePreflightResponse(false, {
    detected_binaries: { snaphu: "/usr/bin/snaphu" },
    blockers: ["stackSentinel.py not found in PATH"],
  });
  fireEvent.click(view.getByTestId("remote-preflight-test-btn"));
  await waitFor(() =>
    assert.equal(view.getByTestId("remote-preflight-dot-slurm").getAttribute("data-status"), "warn"),
  );
  assert.equal(view.getByTestId("remote-preflight-dot-ssh").getAttribute("data-status"), "ok");
  assert.equal(view.getByTestId("remote-preflight-dot-engine").getAttribute("data-status"), "error");

  // 3. Explicit empty sbatch key -> SLURM light turns error
  nextResp = makePreflightResponse(true, {
    detected_binaries: { "stackSentinel.py": "/opt/isce2/stackSentinel.py", sbatch: "" },
    blockers: [],
  });
  fireEvent.click(view.getByTestId("remote-preflight-test-btn"));
  await waitFor(() =>
    assert.equal(view.getByTestId("remote-preflight-dot-slurm").getAttribute("data-status"), "error"),
  );

  // 4. SLURM blocker -> SLURM and Engine lights turn error
  nextResp = makePreflightResponse(false);
  fireEvent.click(view.getByTestId("remote-preflight-test-btn"));
  await waitFor(() =>
    assert.equal(view.getByTestId("remote-preflight-dot-engine").getAttribute("data-status"), "error"),
  );
  assert.equal(view.getByTestId("remote-preflight-dot-slurm").getAttribute("data-status"), "error");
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

test("RemoteComputeSettingsSection: custom dark-safe radios/checkbox, neutral selected card, styled selects, and localized ERR_SSH_KEY_NOT_FOUND probe error", async () => {
  const profile = makeProfile({
    auth: {
      mode: "identity_file",
      identity_file: "/opt/ssh/missing_id_ed25519",
      identities_only: true,
    },
  });

  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [profile],
    preflight: async () => {
      throw {
        code: "ERR_SSH_KEY_NOT_FOUND",
        message_key: "remote_compute.ssh_key_not_found",
        context: "IdentityFile /opt/ssh/missing_id_ed25519 does not exist",
      };
    },
  });

  const view = render(<RemoteComputeSettingsSection />);
  const profileBtn = await waitFor(() =>
    view.getByTestId(`remote-profile-item-${profile.profile_id}`),
  );

  // Neutral selected cluster card (no bright-blue border-sp-accent)
  assert.equal(profileBtn.className.includes("bg-sp-selected"), true);
  assert.equal(profileBtn.className.includes("border-sp-accent"), false);

  // Custom radio buttons preserve radiogroup/radio a11y & checked state with sr-only input
  const radioGroup = view.getByRole("radiogroup");
  assert.ok(radioGroup);
  const radios = view.getAllByRole("radio") as HTMLInputElement[];
  assert.equal(radios.length, 2);
  assert.equal(radios[0].className.includes("sr-only"), true);
  assert.equal(radios[1].className.includes("sr-only"), true);
  assert.equal(radios[0].checked, false);
  assert.equal(radios[1].checked, true);
  assert.equal(radios[0].closest("label")?.getAttribute("data-selected"), "false");
  assert.equal(radios[1].closest("label")?.getAttribute("data-selected"), "true");

  // Custom IdentitiesOnly checkbox preserves role="checkbox" & checked toggle
  const checkbox = view.getByRole("checkbox") as HTMLInputElement;
  assert.equal(checkbox.className.includes("sr-only"), true);
  assert.equal(checkbox.checked, true);
  fireEvent.click(checkbox);
  assert.equal(checkbox.checked, false);
  fireEvent.click(checkbox);
  assert.equal(checkbox.checked, true);

  // Native <select> elements keep compatibility while styled with appearance-none + pr-7
  const hostKeySelect = view.container.querySelector("#rc-host-key-policy") as HTMLSelectElement;
  const probeSelect = view.getByTestId("remote-probe-engine-select") as HTMLSelectElement;
  assert.equal(hostKeySelect.className.includes("appearance-none"), true);
  assert.equal(hostKeySelect.className.includes("pr-7"), true);
  assert.equal(probeSelect.className.includes("appearance-none"), true);
  assert.equal(probeSelect.className.includes("pr-7"), true);

  // Probe failure with ERR_SSH_KEY_NOT_FOUND renders localized summary + trailing code badge
  fireEvent.click(view.getByTestId("remote-preflight-test-btn"));
  const errBanner = await waitFor(() => view.getByTestId("remote-probe-error"));
  const errCode = view.getByTestId("remote-probe-error-code");
  assert.equal((errBanner.textContent || "").includes("[object Object]"), false);
  assert.equal(errCode.textContent, "ERR_SSH_KEY_NOT_FOUND");
  assert.match(errBanner.textContent || "", /未找到指定的 SSH 私钥文件|SSH private key file was not found/);
});
