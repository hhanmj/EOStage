import registryJson from "../../../contracts/v3/error-prescriptions.v1.json" with { type: "json" };

export type ErrorPrescriptionClass =
  | "auth"
  | "network"
  | "rate_limit"
  | "upstream_unavailable"
  | "invalid_input"
  | "quota_limit"
  | "integrity"
  | "filesystem"
  | "not_supported"
  | "environment"
  | "timeout";

export type ErrorActionRoute =
  | "settings_credentials"
  | "retry_task"
  | "clean_redownload"
  | "adjust_query"
  | "inspect_local"
  | "switch_environment"
  | "switch_source"
  | "user_confirm"
  | "none";

export interface ErrorPrescription {
  code: string;
  error_class: ErrorPrescriptionClass;
  retryable: boolean;
  user_guidance: string;
  agent_next_step: string;
  action_route: ErrorActionRoute;
}

interface ErrorPrescriptionRegistry {
  schema_version: number;
  registry_id: string;
  error_classes: string[];
  action_routes: string[];
  prescriptions: ErrorPrescription[];
}

const RAW_PRESCRIPTIONS = Array.isArray(
  (registryJson as Partial<ErrorPrescriptionRegistry> | null | undefined)?.prescriptions,
)
  ? (registryJson as ErrorPrescriptionRegistry).prescriptions
  : [];

const PRESCRIPTIONS: readonly ErrorPrescription[] = RAW_PRESCRIPTIONS.filter(
  (entry): entry is ErrorPrescription =>
    Boolean(entry) && typeof entry.code === "string" && entry.code.trim().length > 0,
);

const BY_CODE: ReadonlyMap<string, ErrorPrescription> = new Map(
  PRESCRIPTIONS.map((entry) => [entry.code.trim().toUpperCase(), entry]),
);

export function listAllErrorPrescriptions(): readonly ErrorPrescription[] {
  return PRESCRIPTIONS;
}

export function lookupErrorPrescription(code: string | null | undefined): ErrorPrescription | null {
  if (!code) return null;
  const normalized = code.trim().toUpperCase();
  if (!normalized) return null;
  return BY_CODE.get(normalized) ?? null;
}

export function inferErrorCodeFromText(text: string | null | undefined): string | null {
  if (!text) return null;
  const trimmed = text.trim();
  if (!trimmed) return null;
  const direct = BY_CODE.get(trimmed.toUpperCase());
  if (direct) return direct.code;

  for (const token of trimmed.split(/[^A-Za-z0-9_]+/)) {
    if (token.length < 4) continue;
    const hit = BY_CODE.get(token.toUpperCase());
    if (hit) return hit.code;
  }

  const lower = trimmed.toLowerCase();
  const mentionsCds =
    lower.includes("cds.climate.copernicus") ||
    lower.includes("cdsapi") ||
    lower.includes("copernicus climate") ||
    lower.includes("required licences") ||
    lower.includes("required licenses");
  const mentionsLicence = lower.includes("licence") || lower.includes("license");
  const mentionsNotAccepted =
    lower.includes("not accepted") ||
    lower.includes("accept the") ||
    lower.includes("terms of use") ||
    lower.includes("403");
  if (mentionsCds && mentionsLicence && mentionsNotAccepted) {
    return "CDS_LICENCE_NOT_ACCEPTED";
  }

  return null;
}

export function resolveErrorPrescription(
  input:
    | string
    | Error
    | {
        code?: string | null;
        error_code?: string | null;
        message?: string | null;
        detail?: string | null;
      }
    | null
    | undefined,
): ErrorPrescription | null {
  if (!input) return null;
  if (typeof input === "string") {
    const inferred = inferErrorCodeFromText(input);
    return inferred ? lookupErrorPrescription(inferred) : null;
  }
  if (input instanceof Error) {
    const inferred = inferErrorCodeFromText(input.message);
    return inferred ? lookupErrorPrescription(inferred) : null;
  }
  const direct =
    lookupErrorPrescription(input.code) ?? lookupErrorPrescription(input.error_code);
  if (direct) return direct;
  const textCandidate =
    inferErrorCodeFromText(input.detail) ?? inferErrorCodeFromText(input.message);
  return textCandidate ? lookupErrorPrescription(textCandidate) : null;
}
