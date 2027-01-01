import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
  FolderOpen,
  Plus,
  Server,
  ShieldCheck,
  Trash2,
  XCircle,
} from "lucide-react";
import { useI18n, type MessageKey } from "../../i18n";
import {
  deleteRemoteProfile,
  deriveIsce2TopsAuxOrbitDirs,
  extractRemoteComputeError,
  formatRemoteComputeError,
  listRemoteProfiles,
  MAX_CONNECT_TIMEOUT_SECS,
  pickSshIdentityFilePath,
  preflightRemoteCompute,
  REMOTE_ENGINE_OPTIONS,
  upsertRemoteProfile,
  type ComputeTargetKind,
  type HostKeyPolicy,
  type InsarStackJobSpec,
  type LocalWsl2Target,
  type RemoteInsarEngineKind,
  type RemotePreflightResponse,
  type RemoteSshProfileRecord,
} from "../../shell/api/remoteCompute";
import {
  DEFAULT_WSL2_DISTRO_NAME,
  DEFAULT_WSL2_SLURM_PARTITION_SENTINEL,
  DEFAULT_WSL2_WORK_ROOT_POSIX,
} from "../../shell/api/wsl2Runtime";
import {
  extractAnyWsl2Code,
  formatWsl2BlockerMessage,
  isWsl2DiagnosticCode,
} from "../../lib/wsl2Localization";
import { Wsl2SetupWizard } from "./Wsl2SetupWizard";

interface ProfileDraft {
  profile_id: string;
  display_name: string;
  target_kind?: ComputeTargetKind;
  wsl2_target?: LocalWsl2Target | null;
  host: string;
  port: string;
  user: string;
  authMode: "ssh_agent" | "identity_file";
  identity_file: string;
  identities_only: boolean;
  host_key_policy: HostKeyPolicy;
  known_hosts_file: string;
  proxy_jump: string;
  default_zone_r_root: string;
  default_zone_w_root: string;
  default_partition: string;
  default_account: string;
  connect_timeout_secs: string;
}

function createBlankDraft(): ProfileDraft {
  return {
    profile_id: "",
    display_name: "",
    host: "",
    port: "22",
    user: "",
    authMode: "ssh_agent",
    identity_file: "",
    identities_only: true,
    host_key_policy: "strict_yes",
    known_hosts_file: "",
    proxy_jump: "",
    default_zone_r_root: "/data/sar_archive",
    default_zone_w_root: "/scratch/insar_runs",
    default_partition: "compute",
    default_account: "",
    connect_timeout_secs: "20",
  };
}

function recordToDraft(record: RemoteSshProfileRecord): ProfileDraft {
  return {
    profile_id: record.profile_id,
    display_name: record.display_name,
    target_kind: record.target_kind,
    wsl2_target: record.wsl2_target ?? null,
    host: record.host,
    port: String(record.port || 22),
    user: record.user,
    authMode: record.auth.mode === "identity_file" ? "identity_file" : "ssh_agent",
    identity_file: record.auth.mode === "identity_file" ? record.auth.identity_file : "",
    identities_only:
      record.auth.mode === "identity_file" ? (record.auth.identities_only ?? true) : true,
    host_key_policy: record.host_key_policy ?? "strict_yes",
    known_hosts_file: record.known_hosts_file ?? "",
    proxy_jump: record.proxy_jump ?? "",
    default_zone_r_root: record.default_zone_r_root ?? "",
    default_zone_w_root: record.default_zone_w_root ?? "",
    default_partition: record.default_partition ?? "",
    default_account: record.default_account ?? "",
    connect_timeout_secs: String(
      Math.min(MAX_CONNECT_TIMEOUT_SECS, Math.max(5, record.connect_timeout_secs || 20)),
    ),
  };
}

function slugifyProfileId(displayName: string, host: string): string {
  const base = (displayName || host || "hpc")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 32);
  return base || `hpc-${Date.now().toString(36)}`;
}

function validateIdentityFilePath(raw: string): MessageKey | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return "settings.remoteCompute.validationIdentityRequired";
  }
  if (trimmed.includes("-----BEGIN")) {
    return "settings.remoteCompute.validationIdentityNoInlineKey";
  }
  if (/(^|[\\/])\.\.([\\/]|$)/.test(trimmed)) {
    return "settings.remoteCompute.validationIdentityNoParentRef";
  }
  const isPosixAbsolute = trimmed.startsWith("/");
  const isWindowsAbsolute = /^[a-zA-Z]:[\\/]/.test(trimmed);
  if (trimmed.startsWith("~") || (!isPosixAbsolute && !isWindowsAbsolute)) {
    return "settings.remoteCompute.validationIdentityAbsolute";
  }
  return null;
}

type TrafficState = "idle" | "ok" | "warn" | "error";

function dotToneClass(state: TrafficState): string {
  switch (state) {
    case "ok":
      return "bg-sp-success-text";
    case "warn":
      return "bg-sp-warning-text";
    case "error":
      return "bg-sp-danger-text";
    default:
      return "bg-sp-text-muted";
  }
}

export const RemoteComputeSettingsSection: React.FC = () => {
  const { t } = useI18n();
  const [profiles, setProfiles] = useState<RemoteSshProfileRecord[]>([]);
  const [loading, setLoading] = useState(true);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [draft, setDraft] = useState<ProfileDraft>(() => createBlankDraft());
  const [saving, setSaving] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [forceDeleteId, setForceDeleteId] = useState<string | null>(null);
  const [notice, setNotice] = useState<{
    kind: "ok" | "error";
    text: string;
    code?: string | null;
    detail?: string | null;
  } | null>(null);

  const [probeEngine, setProbeEngine] = useState<RemoteInsarEngineKind>("isce2_tops_stack");
  const [probing, setProbing] = useState(false);
  const [probeResultState, setProbeResultState] = useState<{
    res: RemotePreflightResponse;
    profileId: string;
    distroName?: string;
  } | null>(null);
  const [probeErrorState, setProbeErrorState] = useState<{
    err: unknown;
    profileId: string;
    distroName?: string;
  } | null>(null);
  const probeOpRef = useRef(0);
  const selectedIdRef = useRef<string | null>(selectedId);
  selectedIdRef.current = selectedId;

  const probeResult =
    probeResultState && probeResultState.profileId === selectedId
      ? probeResultState.res
      : null;
  const probeResultDistroName =
    probeResultState && probeResultState.profileId === selectedId
      ? probeResultState.distroName
      : undefined;

  const activeDistroName = draft.wsl2_target?.distro_name?.trim() || undefined;

  const probeError = useMemo(
    () =>
      probeErrorState && probeErrorState.profileId === selectedId
        ? formatRemoteComputeError(
            probeErrorState.err,
            t as (key: string, params?: Record<string, string | number>) => string,
            { distroName: probeErrorState.distroName },
          )
        : null,
    [probeErrorState, selectedId, t],
  );

  const loadProfiles = useCallback(
    async (preferId?: string | null) => {
      setLoading(true);
      try {
        const list = await listRemoteProfiles();
        setProfiles(list);
        const target =
          (preferId ? list.find((p) => p.profile_id === preferId) : undefined) ?? list[0] ?? null;
        if (target) {
          setSelectedId(target.profile_id);
          setDraft(recordToDraft(target));
        } else {
          setSelectedId(null);
          setDraft(createBlankDraft());
        }
      } catch (err) {
        const formatted = formatRemoteComputeError(
          err,
          t as (key: string, params?: Record<string, string | number>) => string,
          { distroName: activeDistroName },
        );
        const isWsl2Err = isWsl2DiagnosticCode(formatted.code);
        setNotice({
          kind: "error",
          text: t("settings.remoteCompute.loadFailed", {
            error:
              !isWsl2Err && formatted.code
                ? `${formatted.summary} (${formatted.code})`
                : formatted.summary,
          }),
          code: isWsl2Err ? formatted.code : null,
          detail: isWsl2Err ? (formatted.detail ?? formatted.code) : null,
        });
      } finally {
        setLoading(false);
      }
    },
    [t],
  );

  useEffect(() => {
    void loadProfiles();
  }, [loadProfiles]);

  const handleSelectProfile = (record: RemoteSshProfileRecord) => {
    probeOpRef.current += 1;
    setProbing(false);
    setSelectedId(record.profile_id);
    setDraft(recordToDraft(record));
    setForceDeleteId(null);
    setProbeResultState(null);
    setProbeErrorState(null);
    setNotice(null);
  };

  const handleNewProfile = () => {
    probeOpRef.current += 1;
    setProbing(false);
    setSelectedId(null);
    setDraft(createBlankDraft());
    setForceDeleteId(null);
    setProbeResultState(null);
    setProbeErrorState(null);
    setNotice(null);
  };

  const handleBrowseIdentityFile = async () => {
    const picked = await pickSshIdentityFilePath();
    if (picked) {
      setDraft((prev) => ({
        ...prev,
        authMode: "identity_file",
        identity_file: picked,
      }));
    }
  };

  const isSelectedLocalWsl2 = draft.target_kind === "local_wsl2";

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    setNotice(null);
    const displayName = draft.display_name.trim();
    const host = draft.host.trim();
    const user = draft.user.trim();
    if (isSelectedLocalWsl2) {
      if (!displayName) {
        setNotice({ kind: "error", text: t("settings.remoteCompute.validationRequired") });
        return;
      }
    } else {
      if (!displayName || !host || !user) {
        setNotice({ kind: "error", text: t("settings.remoteCompute.validationRequired") });
        return;
      }
      if (draft.authMode === "identity_file") {
        const identityErrKey = validateIdentityFilePath(draft.identity_file);
        if (identityErrKey) {
          setNotice({ kind: "error", text: t(identityErrKey) });
          return;
        }
      }
    }

    const profileId =
      selectedId || draft.profile_id.trim() || slugifyProfileId(displayName, host);
    const portNum = Math.max(1, Math.min(65535, Number(draft.port) || 22));
    const timeoutNum = Math.max(
      5,
      Math.min(MAX_CONNECT_TIMEOUT_SECS, Number(draft.connect_timeout_secs) || 20),
    );

    const payload: RemoteSshProfileRecord = {
      profile_id: profileId,
      display_name: displayName,
      ...(draft.target_kind ? { target_kind: draft.target_kind } : {}),
      ...(draft.wsl2_target ? { wsl2_target: draft.wsl2_target } : {}),
      host,
      port: portNum,
      user,
      auth:
        !isSelectedLocalWsl2 && draft.authMode === "identity_file"
          ? {
              mode: "identity_file",
              identity_file: draft.identity_file.trim(),
              identities_only: draft.identities_only,
            }
          : { mode: "ssh_agent" },
      host_key_policy: draft.host_key_policy,
      known_hosts_file: isSelectedLocalWsl2 ? null : draft.known_hosts_file.trim() || null,
      proxy_jump: isSelectedLocalWsl2 ? null : draft.proxy_jump.trim() || null,
      default_zone_r_root: draft.default_zone_r_root.trim() || null,
      default_zone_w_root: draft.default_zone_w_root.trim() || null,
      default_partition: isSelectedLocalWsl2
        ? draft.default_partition.trim() || DEFAULT_WSL2_SLURM_PARTITION_SENTINEL
        : draft.default_partition.trim() || null,
      default_account: isSelectedLocalWsl2 ? null : draft.default_account.trim() || null,
      connect_timeout_secs: timeoutNum,
    };

    setSaving(true);
    try {
      const saved = await upsertRemoteProfile(payload);
      await loadProfiles(saved.profile_id);
      setNotice({
        kind: "ok",
        text: t("settings.remoteCompute.savedNotice", { name: saved.display_name }),
      });
    } catch (err) {
      const formatted = formatRemoteComputeError(
        err,
        t as (key: string, params?: Record<string, string | number>) => string,
        { distroName: activeDistroName },
      );
      const isWsl2Err = isWsl2DiagnosticCode(formatted.code);
      setNotice({
        kind: "error",
        text: t("settings.remoteCompute.saveFailed", {
          error:
            !isWsl2Err && formatted.code
              ? `${formatted.summary} (${formatted.code})`
              : formatted.summary,
        }),
        code: isWsl2Err ? formatted.code : null,
        detail: isWsl2Err ? (formatted.detail ?? formatted.code) : null,
      });
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async (force = false) => {
    if (!selectedId) return;
    setDeleting(true);
    setNotice(null);
    try {
      await deleteRemoteProfile(selectedId, force);
      probeOpRef.current += 1;
      setProbing(false);
      setForceDeleteId(null);
      setProbeResultState(null);
      setProbeErrorState(null);
      await loadProfiles();
      setNotice({ kind: "ok", text: t("settings.remoteCompute.deletedNotice") });
    } catch (err) {
      const parsed = extractRemoteComputeError(err);
      if (
        !force &&
        (parsed.code === "ERR_PROFILE_HAS_ACTIVE_JOBS" ||
          parsed.message.includes("ERR_PROFILE_HAS_ACTIVE_JOBS"))
      ) {
        setForceDeleteId(selectedId);
      } else {
        const formatted = formatRemoteComputeError(
          err,
          t as (key: string, params?: Record<string, string | number>) => string,
          { distroName: activeDistroName },
        );
        const isWsl2Err = isWsl2DiagnosticCode(formatted.code);
        setNotice({
          kind: "error",
          text: t("settings.remoteCompute.deleteFailed", {
            error:
              !isWsl2Err && formatted.code
                ? `${formatted.summary} (${formatted.code})`
                : formatted.summary,
          }),
          code: isWsl2Err ? formatted.code : null,
          detail: isWsl2Err ? (formatted.detail ?? formatted.code) : null,
        });
      }
    } finally {
      setDeleting(false);
    }
  };

  const effectiveProbeEngine: RemoteInsarEngineKind = isSelectedLocalWsl2
    ? "isce3_compass_nisar"
    : probeEngine;

  const handleProbe = async () => {
    const activeProfileId = selectedId;
    if (!activeProfileId) return;
    const opId = ++probeOpRef.current;
    const capturedDistroName = draft.wsl2_target?.distro_name?.trim() || undefined;
    setProbing(true);
    setProbeErrorState(null);
    setProbeResultState(null);

    const engineMeta =
      REMOTE_ENGINE_OPTIONS.find((opt) => opt.engine === effectiveProbeEngine) ??
      REMOTE_ENGINE_OPTIONS[0];
    const defaultZoneR = isSelectedLocalWsl2 ? "/mnt/c/eostage" : "/data";
    const defaultZoneW = isSelectedLocalWsl2 ? DEFAULT_WSL2_WORK_ROOT_POSIX : "/scratch";
    const zoneRRoot = (draft.default_zone_r_root.trim() || defaultZoneR).replace(/\/+$/, "");
    const zoneWRoot = (draft.default_zone_w_root.trim() || defaultZoneW).replace(/\/+$/, "");
    const topsAuxOrbit =
      effectiveProbeEngine === "isce2_tops_stack"
        ? deriveIsce2TopsAuxOrbitDirs({ zoneRRoot })
        : null;
    const spec: InsarStackJobSpec = {
      target_profile_id: activeProfileId,
      project_id: "settings-probe",
      run_id: `probe-${Date.now().toString(36)}`,
      engine: effectiveProbeEngine,
      sensor: engineMeta.defaultSensor,
      aoi_bbox_snwe: [34.0, 35.0, -118.5, -117.5],
      zone_r_slc_dir: `${zoneRRoot}/slc`,
      zone_r_dem_path: `${zoneRRoot}/dem.tif`,
      ...(topsAuxOrbit
        ? {
            zone_r_aux_dir: topsAuxOrbit.zone_r_aux_dir,
            zone_r_orbit_dir: topsAuxOrbit.zone_r_orbit_dir,
          }
        : {}),
      zone_w_run_dir: `${zoneWRoot}/probe_dryrun`,
      slurm_partition: isSelectedLocalWsl2
        ? draft.default_partition.trim() || DEFAULT_WSL2_SLURM_PARTITION_SENTINEL
        : draft.default_partition.trim() || "compute",
      slurm_account: isSelectedLocalWsl2 ? null : draft.default_account.trim() || null,
      cpus_per_task: 4,
      mem_gb: 16,
      gpus: engineMeta.requiresGpu ? 1 : 0,
      walltime_hours: 1,
      run_remote_mintpy: false,
    };

    try {
      const res = await preflightRemoteCompute(spec);
      if (probeOpRef.current !== opId || selectedIdRef.current !== activeProfileId) {
        return;
      }
      setProbeResultState({
        res,
        profileId: activeProfileId,
        distroName: capturedDistroName,
      });
    } catch (err) {
      if (probeOpRef.current !== opId || selectedIdRef.current !== activeProfileId) {
        return;
      }
      setProbeErrorState({
        err,
        profileId: activeProfileId,
        distroName: capturedDistroName,
      });
    } finally {
      if (probeOpRef.current === opId) {
        setProbing(false);
      }
    }
  };

  const trafficLights = useMemo<{
    ssh: TrafficState;
    slurm: TrafficState;
    engine: TrafficState;
  }>(() => {
    if (probeError) {
      return { ssh: "error", slurm: "error", engine: "error" };
    }
    if (!probeResult) {
      return { ssh: "idle", slurm: "idle", engine: "idle" };
    }
    const { preflight } = probeResult;
    const blockersJoined = preflight.blockers.join(" ").toLowerCase();
    const ssh: TrafficState = blockersJoined.includes("ssh") ? "error" : "ok";
    const slurmBinaryEntries = Object.entries(preflight.detected_binaries ?? {}).filter(
      ([key]) => {
        const k = key.toLowerCase();
        return k === "sbatch" || k === "squeue" || k.includes("slurm");
      },
    );
    const hasEmptySlurmBinary = slurmBinaryEntries.some(([, val]) => !val?.trim());
    const hasExplicitSlurmBinary = slurmBinaryEntries.some(([, val]) =>
      Boolean(val?.trim()),
    );
    const slurm: TrafficState =
      blockersJoined.includes("slurm") ||
      blockersJoined.includes("sbatch") ||
      blockersJoined.includes("squeue") ||
      blockersJoined.includes("partition") ||
      hasEmptySlurmBinary
        ? "error"
        : hasExplicitSlurmBinary ||
            (preflight.passed && probeResult.plan?.slurm_submit_argv?.[0] === "sbatch")
          ? "ok"
          : "warn";
    const engine: TrafficState = preflight.passed
      ? preflight.warnings.length > 0
        ? "warn"
        : "ok"
      : "error";
    return { ssh, slurm, engine };
  }, [probeError, probeResult]);

  const inputClass = "eo-settings-input w-full px-3 py-1.5 text-xs";
  const labelClass = "block text-xs font-medium text-sp-text-secondary mb-1";

  return (
    <div
      data-testid="remote-compute-settings-section"
      className="space-y-4 text-xs text-sp-text"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h3 className="text-sm font-semibold text-sp-text">
            {t("settings.remoteCompute.title")}
          </h3>
          <p className="mt-1 text-xs text-sp-text-muted">
            {t("settings.remoteCompute.subtitle")}
          </p>
        </div>
        {selectedId !== null && (
          <button
            type="button"
            onClick={handleNewProfile}
            className="eo-settings-btn-secondary inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium"
          >
            <Plus className="h-3.5 w-3.5" />
            <span>{t("settings.remoteCompute.newProfileBtn")}</span>
          </button>
        )}
      </div>

      <div className="flex items-start gap-2 rounded-lg border border-sp-line bg-sp-success-bg px-3 py-2 text-xs text-sp-success-text">
        <ShieldCheck className="h-4 w-4 shrink-0 mt-0.5" />
        <span>{t("settings.remoteCompute.securityBanner")}</span>
      </div>

      {notice && (
        <div
          role="status"
          data-testid="remote-profile-notice"
          title={notice.detail ?? undefined}
          className={`rounded-lg border border-sp-line px-3 py-2 space-y-1 text-xs ${
            notice.kind === "ok"
              ? "bg-sp-success-bg text-sp-success-text"
              : "bg-sp-danger-bg text-sp-danger-text"
          }`}
        >
          <div className="flex items-center gap-2">
            {notice.kind === "ok" ? (
              <CheckCircle2 className="h-4 w-4 shrink-0" />
            ) : (
              <XCircle className="h-4 w-4 shrink-0" />
            )}
            <span>{notice.text}</span>
          </div>
          {notice.detail && (
            <details className="pl-6 text-sp-text-muted">
              <summary className="cursor-pointer select-none text-xs hover:text-sp-text-secondary">
                {t("settings.remoteCompute.wsl2.diagnosticCodeLabel")}
              </summary>
              <code className="mt-1 block font-mono text-xs break-all">
                {notice.detail}
              </code>
            </details>
          )}
        </div>
      )}

      <div className="grid grid-cols-1 lg:grid-cols-[260px_1fr] gap-5 items-start">
        <aside className="rounded-xl border border-sp-line bg-sp-card p-3 space-y-2">
          <div className="flex items-center justify-between">
            <span className="text-xs font-semibold text-sp-text-secondary">
              {t("settings.remoteCompute.profilesHeading")}
            </span>
            <span className="text-xs text-sp-text-muted tabular-nums">
              {profiles.length}
            </span>
          </div>

          {loading ? (
            <div className="py-4 text-xs text-sp-text-muted">
              {t("settings.accounts.loading")}
            </div>
          ) : profiles.length === 0 ? (
            <p className="rounded-lg border border-dashed border-sp-line p-3 text-xs text-sp-text-muted leading-relaxed">
              {t("settings.remoteCompute.emptyProfilesHint")}
            </p>
          ) : (
            <ul className="space-y-1.5">
              {profiles.map((profile) => {
                const active = profile.profile_id === selectedId;
                return (
                  <li key={profile.profile_id}>
                    <button
                      type="button"
                      data-testid={`remote-profile-item-${profile.profile_id}`}
                      onClick={() => handleSelectProfile(profile)}
                      className={`w-full text-left rounded-lg border px-2.5 py-2 transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sp-accent/50 ${
                        active
                          ? "border-black/15 dark:border-white/20 bg-sp-selected text-sp-text"
                          : "border-transparent hover:border-sp-line hover:bg-sp-hover text-sp-text-secondary"
                      }`}
                    >
                      <div className="flex items-center gap-1.5 font-medium text-xs truncate">
                        <Server className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                        <span className="truncate">{profile.display_name}</span>
                      </div>
                      <div className="mt-0.5 text-xs text-sp-text-muted truncate font-mono">
                        {profile.target_kind === "local_wsl2"
                          ? `WSL2 · ${profile.wsl2_target?.distro_name ?? DEFAULT_WSL2_DISTRO_NAME}`
                          : `${profile.user}@${profile.host}:${profile.port}`}
                      </div>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </aside>

        <div className="space-y-4">
          <form
            data-testid="remote-profile-form"
            onSubmit={handleSave}
            className="rounded-xl border border-sp-line bg-sp-surface p-4 space-y-4"
          >
            <div className="flex items-center justify-between gap-2">
              <h4 className="text-xs font-semibold text-sp-text">
                {selectedId
                  ? t("settings.remoteCompute.editTitle", {
                      name: draft.display_name || selectedId,
                    })
                  : t("settings.remoteCompute.createTitle")}
              </h4>
              {selectedId && (
                <button
                  type="button"
                  data-testid="remote-profile-delete-btn"
                  disabled={deleting}
                  onClick={() => void handleDelete(false)}
                  className="eo-settings-btn-secondary inline-flex items-center gap-1 rounded-lg px-2.5 py-1 text-xs text-sp-danger-text disabled:opacity-50"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  <span>{t("settings.remoteCompute.deleteProfileBtn")}</span>
                </button>
              )}
            </div>

            {forceDeleteId && (
              <div className="rounded-lg border border-sp-line bg-sp-warning-bg p-3 space-y-2">
                <div className="flex items-start gap-2 text-xs text-sp-warning-text">
                  <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" />
                  <span>{t("settings.remoteCompute.forceDeletePrompt")}</span>
                </div>
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    data-testid="remote-profile-force-delete-confirm-btn"
                    disabled={deleting}
                    onClick={() => void handleDelete(true)}
                    className="rounded-lg border border-sp-danger-text/40 bg-sp-danger-bg px-3 py-1.5 text-xs font-medium text-sp-danger-text hover:opacity-90 disabled:opacity-50"
                  >
                    {t("settings.remoteCompute.confirmForceDeleteBtn")}
                  </button>
                  <button
                    type="button"
                    onClick={() => setForceDeleteId(null)}
                    className="eo-settings-btn-secondary rounded-lg px-3 py-1.5 text-xs"
                  >
                    {t("settings.remoteCompute.cancelBtn")}
                  </button>
                </div>
              </div>
            )}

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div>
                <label className={labelClass} htmlFor="rc-display-name">
                  {t("settings.remoteCompute.displayNameLabel")}
                </label>
                <input
                  id="rc-display-name"
                  type="text"
                  value={draft.display_name}
                  onChange={(e) => setDraft({ ...draft, display_name: e.target.value })}
                  placeholder={t("settings.remoteCompute.displayNamePlaceholder")}
                  className={inputClass}
                />
              </div>

              <div>
                <label className={labelClass} htmlFor="rc-profile-id">
                  {t("settings.remoteCompute.profileIdLabel")}
                </label>
                <input
                  id="rc-profile-id"
                  type="text"
                  value={draft.profile_id}
                  disabled={Boolean(selectedId)}
                  onChange={(e) => setDraft({ ...draft, profile_id: e.target.value })}
                  placeholder={t("settings.remoteCompute.profileIdPlaceholder")}
                  className={`${inputClass} disabled:opacity-60`}
                />
              </div>

              {!isSelectedLocalWsl2 && (
                <>
                  <div>
                    <label className={labelClass} htmlFor="rc-host">
                      {t("settings.remoteCompute.hostLabel")}
                    </label>
                    <input
                      id="rc-host"
                      type="text"
                      value={draft.host}
                      onChange={(e) => setDraft({ ...draft, host: e.target.value })}
                      placeholder={t("settings.remoteCompute.hostPlaceholder")}
                      className={inputClass}
                    />
                  </div>

                  <div className="grid grid-cols-[1fr_92px] gap-2">
                    <div>
                      <label className={labelClass} htmlFor="rc-user">
                        {t("settings.remoteCompute.userLabel")}
                      </label>
                      <input
                        id="rc-user"
                        type="text"
                        value={draft.user}
                        onChange={(e) => setDraft({ ...draft, user: e.target.value })}
                        placeholder={t("settings.remoteCompute.userPlaceholder")}
                        className={inputClass}
                      />
                    </div>
                    <div>
                      <label className={labelClass} htmlFor="rc-port">
                        {t("settings.remoteCompute.portLabel")}
                      </label>
                      <input
                        id="rc-port"
                        type="number"
                        min={1}
                        max={65535}
                        value={draft.port}
                        onChange={(e) => setDraft({ ...draft, port: e.target.value })}
                        className={inputClass}
                      />
                    </div>
                  </div>
                </>
              )}
            </div>

            {!isSelectedLocalWsl2 && (
            <div className="space-y-2">
              <span className={labelClass}>{t("settings.remoteCompute.authModeLabel")}</span>
              <div
                role="radiogroup"
                aria-label={t("settings.remoteCompute.authModeLabel")}
                className="grid grid-cols-1 sm:grid-cols-2 gap-2"
              >
                <label
                  data-selected={draft.authMode === "ssh_agent" ? "true" : "false"}
                  className={`flex items-center gap-2.5 rounded-lg border px-3 py-2 text-xs cursor-pointer transition-colors focus-within:ring-2 focus-within:ring-sp-accent/40 ${
                    draft.authMode === "ssh_agent"
                      ? "border-[#0D0D0D]/25 dark:border-white/30 bg-sp-selected text-sp-text font-medium"
                      : "border-sp-line bg-sp-card text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
                  }`}
                >
                  <input
                    type="radio"
                    name="rc-auth-mode"
                    className="sr-only"
                    checked={draft.authMode === "ssh_agent"}
                    onChange={() => setDraft({ ...draft, authMode: "ssh_agent" })}
                  />
                  <span
                    aria-hidden="true"
                    className={`flex h-4 w-4 shrink-0 items-center justify-center rounded-full border transition-colors ${
                      draft.authMode === "ssh_agent"
                        ? "border-[#0D0D0D] bg-[#0D0D0D] dark:border-[#F4F4F5] dark:bg-[#F4F4F5]"
                        : "border-black/25 dark:border-white/30 bg-transparent"
                    }`}
                  >
                    {draft.authMode === "ssh_agent" && (
                      <span className="h-1.5 w-1.5 rounded-full bg-white dark:bg-[#09090B]" />
                    )}
                  </span>
                  <span>{t("settings.remoteCompute.authSshAgent")}</span>
                </label>
                <label
                  data-selected={draft.authMode === "identity_file" ? "true" : "false"}
                  className={`flex items-center gap-2.5 rounded-lg border px-3 py-2 text-xs cursor-pointer transition-colors focus-within:ring-2 focus-within:ring-sp-accent/40 ${
                    draft.authMode === "identity_file"
                      ? "border-[#0D0D0D]/25 dark:border-white/30 bg-sp-selected text-sp-text font-medium"
                      : "border-sp-line bg-sp-card text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
                  }`}
                >
                  <input
                    type="radio"
                    name="rc-auth-mode"
                    className="sr-only"
                    checked={draft.authMode === "identity_file"}
                    onChange={() => setDraft({ ...draft, authMode: "identity_file" })}
                  />
                  <span
                    aria-hidden="true"
                    className={`flex h-4 w-4 shrink-0 items-center justify-center rounded-full border transition-colors ${
                      draft.authMode === "identity_file"
                        ? "border-[#0D0D0D] bg-[#0D0D0D] dark:border-[#F4F4F5] dark:bg-[#F4F4F5]"
                        : "border-black/25 dark:border-white/30 bg-transparent"
                    }`}
                  >
                    {draft.authMode === "identity_file" && (
                      <span className="h-1.5 w-1.5 rounded-full bg-white dark:bg-[#09090B]" />
                    )}
                  </span>
                  <span>{t("settings.remoteCompute.authIdentityFile")}</span>
                </label>
              </div>

              {draft.authMode === "identity_file" && (
                <div className="space-y-2 pt-1">
                  <label className={labelClass} htmlFor="rc-identity-file">
                    {t("settings.remoteCompute.identityFileLabel")}
                  </label>
                  <div className="flex items-center gap-2">
                    <input
                      id="rc-identity-file"
                      type="text"
                      value={draft.identity_file}
                      onChange={(e) => setDraft({ ...draft, identity_file: e.target.value })}
                      placeholder={t("settings.remoteCompute.identityFilePlaceholder")}
                      className={`${inputClass} font-mono`}
                    />
                    <button
                      type="button"
                      onClick={() => void handleBrowseIdentityFile()}
                      className="eo-settings-btn-secondary inline-flex shrink-0 items-center gap-1 rounded-lg px-3 py-1.5 text-xs"
                    >
                      <FolderOpen className="h-3.5 w-3.5" />
                      <span>{t("settings.remoteCompute.browseIdentityFile")}</span>
                    </button>
                  </div>
                  <label className="inline-flex items-center gap-2 text-xs text-sp-text-secondary cursor-pointer select-none">
                    <input
                      type="checkbox"
                      className="sr-only peer"
                      checked={draft.identities_only}
                      onChange={(e) => setDraft({ ...draft, identities_only: e.target.checked })}
                    />
                    <span
                      aria-hidden="true"
                      className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border transition-colors peer-focus-visible:ring-2 peer-focus-visible:ring-sp-accent/50 ${
                        draft.identities_only
                          ? "border-[#0D0D0D] bg-[#0D0D0D] text-white dark:border-[#F4F4F5] dark:bg-[#F4F4F5] dark:text-[#09090B]"
                          : "border-black/25 dark:border-white/30 bg-transparent"
                      }`}
                    >
                      {draft.identities_only && <Check className="h-3 w-3" strokeWidth={2.5} />}
                    </span>
                    <span>{t("settings.remoteCompute.identitiesOnlyLabel")}</span>
                  </label>
                </div>
              )}
            </div>
            )}

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              {!isSelectedLocalWsl2 && (
                <>
                  <div>
                    <label className={labelClass} htmlFor="rc-host-key-policy">
                      {t("settings.remoteCompute.hostKeyPolicyLabel")}
                    </label>
                    <div className="relative">
                      <select
                        id="rc-host-key-policy"
                        value={draft.host_key_policy}
                        onChange={(e) =>
                          setDraft({ ...draft, host_key_policy: e.target.value as HostKeyPolicy })
                        }
                        className={`${inputClass} appearance-none pr-7`}
                      >
                        <option value="strict_yes">{t("settings.remoteCompute.hostKeyStrict")}</option>
                        <option value="accept_new">{t("settings.remoteCompute.hostKeyAcceptNew")}</option>
                      </select>
                      <ChevronDown
                        className="pointer-events-none absolute right-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-sp-text-muted"
                        aria-hidden="true"
                      />
                    </div>
                  </div>

                  <div>
                    <label className={labelClass} htmlFor="rc-proxy-jump">
                      {t("settings.remoteCompute.proxyJumpLabel")}
                    </label>
                    <input
                      id="rc-proxy-jump"
                      type="text"
                      value={draft.proxy_jump}
                      onChange={(e) => setDraft({ ...draft, proxy_jump: e.target.value })}
                      placeholder={t("settings.remoteCompute.proxyJumpPlaceholder")}
                      className={inputClass}
                    />
                  </div>
                </>
              )}

              <div>
                <label className={labelClass} htmlFor="rc-zone-r">
                  {t("settings.remoteCompute.zoneRRootLabel")}
                </label>
                <input
                  id="rc-zone-r"
                  type="text"
                  value={draft.default_zone_r_root}
                  onChange={(e) => setDraft({ ...draft, default_zone_r_root: e.target.value })}
                  placeholder={t("settings.remoteCompute.zoneRRootPlaceholder")}
                  className={`${inputClass} font-mono`}
                />
              </div>

              <div>
                <label className={labelClass} htmlFor="rc-zone-w">
                  {t("settings.remoteCompute.zoneWRootLabel")}
                </label>
                <input
                  id="rc-zone-w"
                  type="text"
                  value={draft.default_zone_w_root}
                  onChange={(e) => setDraft({ ...draft, default_zone_w_root: e.target.value })}
                  placeholder={t("settings.remoteCompute.zoneWRootPlaceholder")}
                  className={`${inputClass} font-mono`}
                />
              </div>

              {!isSelectedLocalWsl2 && (
                <>
                  <div>
                    <label className={labelClass} htmlFor="rc-partition">
                      {t("settings.remoteCompute.defaultPartitionLabel")}
                    </label>
                    <input
                      id="rc-partition"
                      type="text"
                      value={draft.default_partition}
                      onChange={(e) => setDraft({ ...draft, default_partition: e.target.value })}
                      placeholder={t("settings.remoteCompute.defaultPartitionPlaceholder")}
                      className={inputClass}
                    />
                  </div>

                  <div className="grid grid-cols-[1fr_92px] gap-2">
                    <div>
                      <label className={labelClass} htmlFor="rc-account">
                        {t("settings.remoteCompute.defaultAccountLabel")}
                      </label>
                      <input
                        id="rc-account"
                        type="text"
                        value={draft.default_account}
                        onChange={(e) => setDraft({ ...draft, default_account: e.target.value })}
                        className={inputClass}
                      />
                    </div>
                    <div>
                      <label className={labelClass} htmlFor="rc-timeout">
                        {t("settings.remoteCompute.connectTimeoutLabel")}
                      </label>
                      <input
                        id="rc-timeout"
                        type="number"
                        min={5}
                        max={MAX_CONNECT_TIMEOUT_SECS}
                        value={draft.connect_timeout_secs}
                        onChange={(e) => setDraft({ ...draft, connect_timeout_secs: e.target.value })}
                        className={`${inputClass} tabular-nums`}
                      />
                    </div>
                  </div>
                </>
              )}
            </div>

            <div className="flex items-center justify-end gap-2 pt-1">
              <button
                type="submit"
                data-testid="remote-profile-save-btn"
                disabled={saving}
                className="eo-settings-btn-primary inline-flex items-center gap-1.5 rounded-lg px-4 py-1.5 text-xs font-medium disabled:opacity-50"
              >
                <span>
                  {saving
                    ? t("settings.remoteCompute.savingBtn")
                    : t("settings.remoteCompute.saveProfileBtn")}
                </span>
              </button>
            </div>
          </form>

          {selectedId && (
            <div className="rounded-xl border border-sp-line bg-sp-surface p-4 space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <Activity className="h-4 w-4 text-sp-text-muted" />
                  <span className="text-xs font-semibold text-sp-text">
                    {t("settings.remoteCompute.probeHeading")}
                  </span>
                </div>
                <div className="flex items-center gap-2">
                  <div className="relative">
                    <select
                      aria-label={t("settings.remoteCompute.probeEngineLabel")}
                      data-testid="remote-probe-engine-select"
                      value={effectiveProbeEngine}
                      disabled={isSelectedLocalWsl2}
                      onChange={(e) => setProbeEngine(e.target.value as RemoteInsarEngineKind)}
                      className="eo-settings-input appearance-none px-2.5 pr-7 py-1 text-xs disabled:opacity-70"
                    >
                      {(isSelectedLocalWsl2
                        ? REMOTE_ENGINE_OPTIONS.filter((opt) => opt.engine === "isce3_compass_nisar")
                        : REMOTE_ENGINE_OPTIONS
                      ).map((opt) => (
                        <option key={opt.engine} value={opt.engine}>
                          {t(`panels.insarRemote.engines.${opt.engine}` as MessageKey)}
                        </option>
                      ))}
                    </select>
                    <ChevronDown
                      className="pointer-events-none absolute right-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-sp-text-muted"
                      aria-hidden="true"
                    />
                  </div>
                  <button
                    type="button"
                    data-testid="remote-preflight-test-btn"
                    disabled={probing}
                    onClick={() => void handleProbe()}
                    className="eo-settings-btn-primary inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium disabled:opacity-50"
                  >
                    <span>
                      {probing
                        ? t("settings.remoteCompute.probingBtn")
                        : t("settings.remoteCompute.probeBtn")}
                    </span>
                  </button>
                </div>
              </div>

              <div
                data-testid="remote-preflight-grid"
                className="grid grid-cols-3 gap-2"
              >
                {(
                  [
                    {
                      id: "remote-preflight-dot-ssh",
                      label: isSelectedLocalWsl2
                        ? t("settings.remoteCompute.probeWsl2Label")
                        : t("settings.remoteCompute.probeSshLabel"),
                      state: trafficLights.ssh,
                    },
                    {
                      id: "remote-preflight-dot-slurm",
                      label: isSelectedLocalWsl2
                        ? t("settings.remoteCompute.probeSandboxLabel")
                        : t("settings.remoteCompute.probeSlurmLabel"),
                      state: trafficLights.slurm,
                    },
                    {
                      id: "remote-preflight-dot-engine",
                      label: t("settings.remoteCompute.probeEngineItemLabel"),
                      state: trafficLights.engine,
                    },
                  ] as const
                ).map((item) => (
                  <div
                    key={item.id}
                    className="flex items-center gap-2 rounded-lg border border-sp-line bg-sp-card px-2.5 py-2"
                  >
                    <span
                      data-testid={item.id}
                      data-status={item.state}
                      className={`h-2.5 w-2.5 rounded-full shrink-0 ${dotToneClass(item.state)}`}
                    />
                    <span className="text-xs font-medium text-sp-text-secondary truncate">
                      {item.label}
                    </span>
                  </div>
                ))}
              </div>

              {probeError && (() => {
                const isWsl2Err = isWsl2DiagnosticCode(probeError.code);
                const rawDiag = probeError.detail ?? probeError.code ?? undefined;
                return (
                  <div
                    role="alert"
                    data-testid="remote-probe-error"
                    title={rawDiag}
                    className="rounded-lg border border-sp-line bg-sp-danger-bg px-3 py-2 space-y-1 text-xs text-sp-danger-text"
                  >
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="break-words">
                        {t("settings.remoteCompute.probeFailed", { error: probeError.summary })}
                      </span>
                      {probeError.code && !isWsl2Err && (
                        <code
                          data-testid="remote-probe-error-code"
                          className="rounded-sp-sm border border-sp-danger-text/20 bg-sp-surface/60 px-1.5 py-0.5 font-mono text-xs text-sp-text-muted shrink-0"
                        >
                          {probeError.code}
                        </code>
                      )}
                    </div>
                    {isWsl2Err && rawDiag && (
                      <details className="text-sp-text-muted">
                        <summary className="cursor-pointer select-none text-xs hover:text-sp-text-secondary">
                          {t("settings.remoteCompute.wsl2.diagnosticCodeLabel")}
                        </summary>
                        <code
                          data-testid="remote-probe-error-code"
                          className="mt-1 block font-mono text-xs break-all"
                        >
                          {rawDiag}
                        </code>
                      </details>
                    )}
                  </div>
                );
              })()}

              {probeResult && (
                <div className="space-y-2 rounded-lg border border-sp-line bg-sp-card p-3 text-xs">
                  <div className="flex flex-wrap items-center gap-2">
                    <span
                      className={`font-semibold ${
                        probeResult.preflight.passed
                          ? "text-sp-success-text"
                          : "text-sp-danger-text"
                      }`}
                    >
                      {probeResult.preflight.passed
                        ? t("settings.remoteCompute.probePassed")
                        : t("settings.remoteCompute.probeBlocked")}
                    </span>
                    {probeResult.preflight.engine_version && (
                      <span className="text-sp-text-muted">
                        · {probeResult.preflight.engine_version}
                      </span>
                    )}
                    <span className="text-sp-text-muted">
                      ·{" "}
                      {t("settings.remoteCompute.probeZoneWFree", {
                        gb: probeResult.preflight.zone_w_free_gb.toFixed(1),
                      })}
                    </span>
                    <span className="text-sp-text-muted">
                      ·{" "}
                      {probeResult.preflight.gpu_available
                        ? t("settings.remoteCompute.probeGpuAvailable", {
                            model: probeResult.preflight.gpu_model ?? "GPU",
                          })
                        : t("settings.remoteCompute.probeGpuUnavailable")}
                    </span>
                  </div>

                  {probeResult.preflight.blockers.length > 0 && (() => {
                    const translateDynamic = t as (key: string, params?: Record<string, string | number>) => string;
                    const localizedBlockers = probeResult.preflight.blockers.map((b) => {
                      const wsl2Code = extractAnyWsl2Code(b);
                      return wsl2Code
                        ? formatWsl2BlockerMessage(b, translateDynamic, probeResultDistroName)
                        : { code: null as string | null, message: b, raw: b };
                    });
                    const rawWsl2Diagnostics = localizedBlockers
                      .filter((entry) => Boolean(entry.code))
                      .map((entry) => entry.raw);
                    return (
                      <div className="space-y-1">
                        <ul className="list-disc pl-4 space-y-0.5 text-sp-danger-text">
                          {localizedBlockers.map((entry, i) => (
                            <li
                              key={i}
                              title={entry.code ? entry.raw : undefined}
                              data-blocker-code={entry.code ?? undefined}
                            >
                              {entry.message}
                            </li>
                          ))}
                        </ul>
                        {rawWsl2Diagnostics.length > 0 && (
                          <details className="text-sp-text-muted">
                            <summary className="cursor-pointer select-none text-xs hover:text-sp-text-secondary">
                              {t("settings.remoteCompute.wsl2.diagnosticCodeLabel")}
                            </summary>
                            <ul className="mt-1 space-y-0.5 font-mono text-xs break-all">
                              {rawWsl2Diagnostics.map((raw, i) => (
                                <li key={i}>{raw}</li>
                              ))}
                            </ul>
                          </details>
                        )}
                      </div>
                    );
                  })()}

                  {probeResult.preflight.warnings.length > 0 && (
                    <ul className="list-disc pl-4 space-y-0.5 text-sp-warning-text">
                      {probeResult.preflight.warnings.map((w, i) => (
                        <li key={i}>{w}</li>
                      ))}
                    </ul>
                  )}
                </div>
              )}
            </div>
          )}
        </div>
      </div>

      <Wsl2SetupWizard
        onProfileSynced={(saved) => {
          setProfiles((prev) => {
            const next = prev.filter((p) => p.profile_id !== saved.profile_id);
            next.push(saved);
            next.sort((a, b) => a.profile_id.localeCompare(b.profile_id));
            return next;
          });
        }}
      />
    </div>
  );
};
