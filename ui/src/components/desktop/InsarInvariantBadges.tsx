import { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Info,
  Loader2,
  ShieldCheck,
  XCircle,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  isFiniteNumber,
  type InsarTsAuditInvariantsResponse,
  type InsarTsAuditStatus,
  type InsarTsInvariantFlag,
  type InsarTsInvariantSeverity,
  type InsarTsWorkspaceSummaryResponse,
} from "@/lib/insarTsBridge";

const INVARIANT_LABEL_KEYS: Record<
  string,
  {
    title:
      | "panels.hyp3.invSign001Title"
      | "panels.hyp3.invAlias002Title"
      | "panels.hyp3.invCrs003Title"
      | "panels.hyp3.invRef004Title"
      | "panels.hyp3.invEpoch005Title"
      | "panels.hyp3.invOrbit006Title"
      | "panels.hyp3.invBounds007Title";
    desc:
      | "panels.hyp3.invSign001Desc"
      | "panels.hyp3.invAlias002Desc"
      | "panels.hyp3.invCrs003Desc"
      | "panels.hyp3.invRef004Desc"
      | "panels.hyp3.invEpoch005Desc"
      | "panels.hyp3.invOrbit006Desc"
      | "panels.hyp3.invBounds007Desc";
  }
> = {
  "INV-SIGN-001": {
    title: "panels.hyp3.invSign001Title",
    desc: "panels.hyp3.invSign001Desc",
  },
  "INV-ALIAS-002": {
    title: "panels.hyp3.invAlias002Title",
    desc: "panels.hyp3.invAlias002Desc",
  },
  "INV-CRS-003": {
    title: "panels.hyp3.invCrs003Title",
    desc: "panels.hyp3.invCrs003Desc",
  },
  "INV-REF-004": {
    title: "panels.hyp3.invRef004Title",
    desc: "panels.hyp3.invRef004Desc",
  },
  "INV-EPOCH-005": {
    title: "panels.hyp3.invEpoch005Title",
    desc: "panels.hyp3.invEpoch005Desc",
  },
  "INV-ORBIT-006": {
    title: "panels.hyp3.invOrbit006Title",
    desc: "panels.hyp3.invOrbit006Desc",
  },
  "INV-BOUNDS-007": {
    title: "panels.hyp3.invBounds007Title",
    desc: "panels.hyp3.invBounds007Desc",
  },
};

function localizeInvariantValue(
  code: string,
  field: "measured" | "threshold",
  val: unknown,
  t: ReturnType<typeof useI18n>["t"],
): string {
  if (val === null || val === undefined) return "--";
  if (typeof val === "number") {
    if (!Number.isFinite(val)) return "NaN";
    if (code === "INV-ALIAS-002") {
      return `${val} mm/px`;
    }
    if (code === "INV-REF-004" && field === "threshold" && Math.abs(val) < 0.01) {
      return `${val} m`;
    }
    return String(val);
  }
  if (typeof val === "boolean") {
    return val ? t("panels.hyp3.invValTrue") : t("panels.hyp3.invValFalse");
  }
  if (typeof val === "object" && !Array.isArray(val)) {
    const rec = val as Record<string, unknown>;
    if ("primary_orbit" in rec || "comparison_orbit" in rec) {
      const primaryOrbit =
        typeof rec.primary_orbit === "string"
          ? localizeOrbitDir(rec.primary_orbit, t)
          : t("panels.hyp3.invValUnknown");
      const compOrbit =
        typeof rec.comparison_orbit === "string"
          ? localizeOrbitDir(rec.comparison_orbit, t)
          : t("panels.hyp3.invValUnknown");
      const primaryWl =
        typeof rec.primary_wavelength_m === "number" && Number.isFinite(rec.primary_wavelength_m) && rec.primary_wavelength_m > 0
          ? `${rec.primary_wavelength_m.toFixed(6)} m`
          : t("panels.hyp3.invValUnknown");
      const compWl =
        typeof rec.comparison_wavelength_m === "number" && Number.isFinite(rec.comparison_wavelength_m) && rec.comparison_wavelength_m > 0
          ? `${rec.comparison_wavelength_m.toFixed(6)} m`
          : t("panels.hyp3.invValUnknown");
      return t("panels.hyp3.invValOrbitStruct", {
        primaryOrbit,
        primaryWavelength: primaryWl,
        compOrbit,
        compWavelength: compWl,
      });
    }
  }
  if (typeof val === "string") {
    const trimmed = val.trim();
    const upper = trimmed.toUpperCase();
    if (upper === "ASCENDING") return t("panels.hyp3.invOrbitAscending");
    if (upper === "DESCENDING") return t("panels.hyp3.invOrbitDescending");
    if (upper === "UNKNOWN_OR_INVALID") return t("panels.hyp3.invValUnknown");
    switch (trimmed) {
      case "assumed_positive_toward_satellite":
        return t("panels.hyp3.invValAssumedPositiveToward");
      case "positive_toward_satellite":
        return t("panels.hyp3.invValPositiveToward");
      case "out_of_bounds":
        return t("panels.hyp3.invValOutOfBounds");
      case "masked_nodata":
        return t("panels.hyp3.invValMaskedNodata");
      case "contained":
        return t("panels.hyp3.invValContained");
      case "non-finite":
        return t("panels.hyp3.invValNonFinite");
      case "unknown":
        return t("panels.hyp3.invValUnknown");
      case "in_bounds reference pixel":
        return t("panels.hyp3.invThreshRefInBounds");
      case "unmasked reference pixel":
        return t("panels.hyp3.invThreshRefUnmasked");
      case "maskTempCoh.h5 present":
        return t("panels.hyp3.invThreshRefMaskPresent");
      case "0 <= row < n_rows, 0 <= col < n_cols":
        return t("panels.hyp3.invThreshBoundsGridRange");
      case "matching dimensions, transform, and CRS across companion layers":
        return t("panels.hyp3.invThreshCrsMatching");
      case "explicit EPSG/UTM_ZONE and X_FIRST/Y_FIRST/X_STEP/Y_STEP":
        return t("panels.hyp3.invThreshCrsExplicit");
      case "strictly increasing valid YYYYMMDD":
        return t("panels.hyp3.invThreshEpochStrict");
      case "dates[i] < dates[i+1]":
        return t("panels.hyp3.invThreshEpochIncreasing");
      case ">= 1 valid YYYYMMDD epoch":
        return t("panels.hyp3.invThreshEpochMinOne");
      case "all finite (0.0 preserved as valid)":
        return t("panels.hyp3.invThreshEpochFinite");
      case "canonical ASCENDING/DESCENDING and positive finite wavelength":
        return t("panels.hyp3.invThreshOrbitCanonical");
      case "same canonical orbit direction and positive wavelength band for raw LOS comparison":
        return t("panels.hyp3.invThreshOrbitDualMatch");
      case "matching canonical orbit direction and positive wavelength":
        return t("panels.hyp3.invThreshOrbitDualMatch");
      case "workspace-relative non-symlink path, no clamping":
        return t("panels.hyp3.invThreshBoundsConfined");
      case "in_bounds, unmasked, finite DEM, tcoh>=0.70, |ts|<1e-6m":
        return t("panels.hyp3.invThreshRefFull");
      case "REF_DATE present in timeseries dates":
        return t("panels.hyp3.invThreshRefDatePresent");
      case "finite DEM":
        return t("panels.hyp3.invThreshRefFiniteDem");
      default:
        return val;
    }
  }
  try {
    return JSON.stringify(val);
  } catch {
    return String(val);
  }
}

function formatRawInvariantValue(val: unknown): string {
  if (val === null || val === undefined) return "--";
  if (typeof val === "string") return val;
  if (typeof val === "number" || typeof val === "boolean") return String(val);
  try {
    return JSON.stringify(val);
  } catch {
    return String(val);
  }
}

function localizeOrbitDir(raw: string, t: ReturnType<typeof useI18n>["t"]): string {
  const norm = raw.trim().toUpperCase();
  if (norm === "ASCENDING") return t("panels.hyp3.invOrbitAscending");
  if (norm === "DESCENDING") return t("panels.hyp3.invOrbitDescending");
  if (norm === "UNKNOWN" || norm === "UNKNOWN_OR_INVALID" || !norm) {
    return t("panels.hyp3.invValUnknown");
  }
  return raw.trim();
}

function localizeWavelengthToken(raw: string, t: ReturnType<typeof useI18n>["t"]): string {
  let cleaned = raw.trim();
  // Unwrap legacy Rust Debug Option<f64> formatting like "Some(0.05546576) m" or "None m".
  const someMatch = cleaned.match(/^Some\(\s*([0-9.eE+-]+)\s*\)(?:\s*m)?$/);
  if (someMatch) {
    const n = Number.parseFloat(someMatch[1]);
    return Number.isFinite(n) && n > 0 ? `${n.toFixed(6)} m` : t("panels.hyp3.invValUnknown");
  }
  if (/^None(?:\s*m)?$/i.test(cleaned) || /^unknown$/i.test(cleaned)) {
    return t("panels.hyp3.invValUnknown");
  }
  cleaned = cleaned.replace(/\s*m$/i, "").trim();
  const parsed = Number.parseFloat(cleaned);
  if (Number.isFinite(parsed) && parsed > 0) {
    return `${parsed.toFixed(6)} m`;
  }
  return t("panels.hyp3.invValUnknown");
}

function localizeInvariantMessage(
  code: string,
  rawMsg: string,
  t: ReturnType<typeof useI18n>["t"],
): string {
  const msg = (rawMsg ?? "").trim();
  if (!msg) return "";

  if (code === "INV-SIGN-001") {
    if (msg.includes("explicitly tagged positive_toward_satellite")) {
      return t("panels.hyp3.invMsgSignExplicit");
    }
    if (msg.includes("default MintPy positive_toward_satellite")) {
      return t("panels.hyp3.invMsgSignDefault");
    }
    const m = msg.match(/got '([^']*)'/);
    if (m) return t("panels.hyp3.invMsgSignMissing", { value: m[1] });
  }
  if (code === "INV-ALIAS-002") {
    if (msg.includes("WAVELENGTH metadata is missing")) {
      return t("panels.hyp3.invMsgAliasNoWavelength");
    }
    if (msg.includes("no valid adjacent-pixel gradient pairs supplied")) {
      return t("panels.hyp3.invMsgAliasNoPairs");
    }
    let m = msg.match(/adjacent gradient ([\d.]+) mm\/px exceeds lambda\/4 Nyquist ceiling \(([\d.]+) mm\/px\)/);
    if (m) return t("panels.hyp3.invMsgAliasExceeded", { grad: m[1], limit: m[2] });
    m = msg.match(/Adjacent gradient ([\d.]+) mm\/px exceeds 0\.8 \* lambda\/4 warning threshold \(([\d.]+) mm\/px\)/);
    if (m) return t("panels.hyp3.invMsgAliasWarn", { grad: m[1], limit: m[2] });
    m = msg.match(/Maximum adjacent gradient ([\d.]+) mm\/px is within 0\.8 \* lambda\/4 \(([\d.]+) mm\/px\)/);
    if (m) return t("panels.hyp3.invMsgAliasPass", { grad: m[1], limit: m[2] });
  }
  if (code === "INV-CRS-003") {
    if (msg.includes("no companion MintPy HDF5 layers were supplied")) {
      return t("panels.hyp3.invMsgCrsNoCompanions");
    }
    const mismatchMatch = msg.match(
      /^GRID_OR_CRS_MISMATCH:\s*companion layer\(s\) disagree with primary grid (\S+)\s*\(crs=([^)]+)\):\s*(.+)$/,
    );
    if (mismatchMatch) {
      return t("panels.hyp3.invMsgCrsMismatch", {
        grid: mismatchMatch[1],
        crs: mismatchMatch[2],
        details: mismatchMatch[3],
      });
    }
    if (msg.includes("CRS or affine transform metadata is incomplete")) {
      const m = msg.match(/across (\d+) companion/);
      return t("panels.hyp3.invMsgCrsIncomplete", { count: m?.[1] ?? "0" });
    }
    if (msg.includes("share identical grid dimensions")) {
      const m = msg.match(/Primary and (\d+) companion.*CRS \(([^)]+)\)/);
      return t("panels.hyp3.invMsgCrsPass", { count: m?.[1] ?? "0", crs: m?.[2] ?? "unknown" });
    }
  }
  if (code === "INV-REF-004") {
    if (msg.includes("REF_Y/REF_X metadata is missing")) {
      return t("panels.hyp3.invMsgRefMissing");
    }
    if (msg.includes("Reference pixel is missing or out of grid bounds")) {
      return t("panels.hyp3.invMsgRefMissingOrOob");
    }
    if (msg.includes("Reference pixel is masked (valid_mask == 0 or fill)")) {
      return t("panels.hyp3.invMsgRefMaskedGeneric");
    }
    if (msg.includes("Reference pixel mask status was not reported by backend")) {
      return t("panels.hyp3.invMsgRefMaskUnreported");
    }
    if (msg.includes("Mask file is absent; reference and target masking could not be verified")) {
      return t("panels.hyp3.invMsgRefMaskAbsent");
    }
    if (msg.includes("Reference pixel REF_DATE displacement is non-finite")) {
      return t("panels.hyp3.invMsgRefNoTsGeneric");
    }
    if (msg.includes("Reference pixel temporal coherence is non-finite")) {
      return t("panels.hyp3.invMsgRefNoTcohGeneric");
    }
    if (msg.includes("Reference pixel DEM height is non-finite")) {
      return t("panels.hyp3.invMsgRefNoDemGeneric");
    }
    let m = msg.match(/Reference pixel \(([^)]+)\) is out of grid bounds \(([^)]+)\)/);
    if (m) return t("panels.hyp3.invMsgRefOob", { pixel: m[1], grid: m[2] });
    m = msg.match(/Reference pixel \(([^)]+)\) is masked or contains non-finite/);
    if (m) return t("panels.hyp3.invMsgRefMasked", { pixel: m[1] });
    m = msg.match(/Reference pixel \(([^)]+)\) has missing or non-finite DEM/);
    if (m) return t("panels.hyp3.invMsgRefNoDem", { pixel: m[1] });
    if (msg.includes("REF_DATE attribute is missing")) {
      return t("panels.hyp3.invMsgRefNoDate");
    }
    m = msg.match(/Reference pixel residual \|ts\[ref_date,\s*([^\]]+)\]\|\s*=\s*([^\s]+)\s*m exceeds 1e-6 m tolerance/);
    if (m) return t("panels.hyp3.invMsgRefResidual", { pixel: m[1], value: m[2] });
    m = msg.match(/Reference pixel \(([^)]+)\) has missing or non-finite REF_DATE displacement/);
    if (m) return t("panels.hyp3.invMsgRefNoTs", { pixel: m[1] });
    m = msg.match(/Reference pixel \(([^)]+)\) has missing or non-finite temporal coherence/);
    if (m) return t("panels.hyp3.invMsgRefNoTcoh", { pixel: m[1] });
    m = msg.match(/temporal coherence \(([\d.]+)\) fails >= ([\d.]+) check/);
    if (m) return t("panels.hyp3.invMsgRefLowTcoh", { tcoh: m[1], min: m[2] });
    m = msg.match(/temporal coherence \(([\d.]+)\) is below recommended ([\d.]+)/);
    if (m) return t("panels.hyp3.invMsgRefLowTcoh", { tcoh: m[1], min: m[2] });
    m = msg.match(/companion check\(s\) could not be evaluated \(missing: ([^)]+)\)/);
    if (m) return t("panels.hyp3.invMsgRefPartial", { missing: m[1] });
    m = msg.match(/Reference pixel \(([^)]+)\) is in bounds, unmasked, has finite DEM/);
    if (m) return t("panels.hyp3.invMsgRefPass", { pixel: m[1] });
  }
  if (code === "INV-EPOCH-005") {
    if (msg.includes("timeseries.h5 is absent")) {
      return t("panels.hyp3.invMsgEpochAbsent");
    }
    if (msg.includes("Epoch date list is empty")) {
      return t("panels.hyp3.invMsgEpochEmpty");
    }
    let m = msg.match(/Epoch at index (\d+) \('([^']*)'\) is not a valid Gregorian YYYYMMDD date/);
    if (m) return t("panels.hyp3.invMsgEpochInvalidDate", { idx: m[1], date: m[2] });
    m = msg.match(/Epochs are not strictly monotonic at index (\d+) \('([^']*)'\)/);
    if (m) return t("panels.hyp3.invMsgEpochNonMonotonic", { idx: m[1], date: m[2] });
    m = msg.match(/Time-series length \((\d+)\) does not match epoch count \((\d+)\)/);
    if (m) return t("panels.hyp3.invMsgEpochLengthMismatch", { seriesLen: m[1], epochCount: m[2] });
    if (msg.includes("per-pixel finiteness is evaluated on point queries")) {
      const m2 = msg.match(/^(\d+) epochs/);
      return t("panels.hyp3.invMsgEpochSummary", { count: m2?.[1] ?? "0" });
    }
    if (msg.includes("finite values preserved")) {
      const m2 = msg.match(/^(\d+) epochs/);
      return t("panels.hyp3.invMsgEpochPass", { count: m2?.[1] ?? "0" });
    }
    if (msg.includes("contains NaN/Inf values")) {
      return t("panels.hyp3.invMsgEpochNonFinite");
    }
  }
  if (code === "INV-ORBIT-006") {
    const singleMatch = msg.match(
      /^Single-track workspace audit \(orbit=([^,]+),\s*wavelength=(.+)\)\.$/,
    );
    if (singleMatch) {
      return t("panels.hyp3.invMsgOrbitSingle", {
        orbit: localizeOrbitDir(singleMatch[1], t),
        wavelength: localizeWavelengthToken(singleMatch[2], t),
      });
    }
    const dualMismatch = msg.match(
      /^ORBIT_GEOMETRY_MISMATCH:\s*primary \(orbit=([^,]+),\s*wavelength=([^)]+)\)\s*vs comparison \(orbit=([^,]+),\s*wavelength=([^)]+)\)\.$/,
    );
    if (dualMismatch) {
      return t("panels.hyp3.invMsgOrbitDualMismatch", {
        primaryOrbit: localizeOrbitDir(dualMismatch[1], t),
        primaryWavelength: localizeWavelengthToken(dualMismatch[2], t),
        compOrbit: localizeOrbitDir(dualMismatch[3], t),
        compWavelength: localizeWavelengthToken(dualMismatch[4], t),
      });
    }
    if (msg.includes("share matching canonical orbit pass direction")) {
      return t("panels.hyp3.invMsgOrbitDualPass");
    }
  }
  if (code === "INV-BOUNDS-007") {
    if (msg.includes("is out of bounds and was NOT clamped")) {
      return t("panels.hyp3.invMsgBoundsOob");
    }
    if (msg.includes("Path confinement verified; sample is masked/nodata")) {
      return t("panels.hyp3.invMsgBoundsMasked");
    }
    if (msg.includes("Workspace path containment and no-clamp bounds verified")) {
      return t("panels.hyp3.invMsgBoundsPass");
    }
  }
  return msg;
}

function localizeInvariantRemediation(
  code: string,
  rawRemediation: string,
  t: ReturnType<typeof useI18n>["t"],
): string {
  const rem = rawRemediation.trim();
  if (!rem) return "";
  if (rem.includes("Record explicit LOS sign metadata")) {
    return t("panels.hyp3.invRemSignExplicit");
  }
  if (rem.includes("Verify MintPy/D-InSAR metadata exports positive_toward_satellite")) {
    return t("panels.hyp3.invRemSignVerify");
  }
  if (rem.includes("Populate WAVELENGTH attribute")) {
    return t("panels.hyp3.invRemAliasWavelength");
  }
  if (rem.includes("Use shorter temporal baselines")) {
    return t("panels.hyp3.invRemAliasExceeded");
  }
  if (rem.includes("Inspect wrapped fringes and connected components")) {
    return t("panels.hyp3.invRemAliasWarn");
  }
  if (rem.includes("Re-align or re-geocode companion")) {
    return t("panels.hyp3.invRemCrsAlign");
  }
  if (rem.includes("Populate EPSG or UTM_ZONE")) {
    return t("panels.hyp3.invRemCrsMetadata");
  }
  if (rem.includes("Consider moving the reference point to bedrock")) {
    return t("panels.hyp3.invRemRefLowTcoh");
  }
  if (rem.includes("Re-run reference_point stage on a stable coherent pixel")) {
    return t("panels.hyp3.invRemRefRerun");
  }
  if (rem.includes("Select a valid reference pixel strictly inside the raster grid")) {
    return t("panels.hyp3.invRemRefInsideGrid");
  }
  if (rem.includes("Relocate the reference point to an unmasked, stable coherent scatterer") ||
      rem.includes("Relocate reference pixel to an unmasked, coherent scatterer")) {
    return t("panels.hyp3.invRemRefUnmasked");
  }
  if (rem.includes("Relocate the reference point to a pixel with valid DEM elevation") ||
      rem.includes("Relocate reference pixel to valid DEM coverage")) {
    return t("panels.hyp3.invRemRefDem");
  }
  if (rem.includes("Update REF_DATE to a valid epoch present in timeseries.h5")) {
    return t("panels.hyp3.invRemRefDate");
  }
  if (rem.includes("Re-reference timeseries.h5 to (REF_DATE, REF_Y, REF_X)")) {
    return t("panels.hyp3.invRemRefRereference");
  }
  if (rem.includes("Re-reference timeseries.h5 to a valid unmasked pixel at REF_DATE")) {
    return t("panels.hyp3.invRemRefValidUnmasked");
  }
  if (rem.includes("Relocate the reference point to a coherent pixel") ||
      rem.includes("Relocate reference pixel to a coherent scatterer") ||
      rem.includes("Relocate reference pixel to a finite coherent scatterer") ||
      rem.includes("Select a coherent reference pixel (>= 0.70)")) {
    return t("panels.hyp3.invRemRefCoherent");
  }
  if (rem.includes("Verify timeseries.h5 contains a non-empty 'date' dataset")) {
    return t("panels.hyp3.invRemEpochNonEmpty");
  }
  if (rem.includes("Rebuild timeseries.h5 date vector with valid YYYYMMDD epochs")) {
    return t("panels.hyp3.invRemEpochRebuildDates");
  }
  if (rem.includes("Sort and deduplicate epochs in timeseries.h5")) {
    return t("panels.hyp3.invRemEpochSortDedup");
  }
  if (rem.includes("Rebuild timeseries.h5 so displacement samples align 1-to-1 with dates")) {
    return t("panels.hyp3.invRemEpochAlignSamples");
  }
  if (rem.includes("Choose an unmasked pixel or inspect maskTempCoh.h5")) {
    return t("panels.hyp3.invRemEpochUnmasked");
  }
  if (rem.includes("Populate canonical ORBIT_DIRECTION")) {
    return t("panels.hyp3.invRemOrbitMetadata");
  }
  if (rem.includes("Never directly difference or average ascending and descending LOS rasters")) {
    return t("panels.hyp3.invRemOrbitDualDecomp");
  }
  if (code === "INV-BOUNDS-007" && rem.includes("Query coordinates strictly")) {
    return t("panels.hyp3.invRemBoundsInside");
  }
  return rem;
}

function severityClasses(severity: InsarTsInvariantSeverity | InsarTsAuditStatus): string {
  if (severity === "fail") {
    return "border-sp-danger-strong/40 bg-sp-danger-bg text-sp-danger-text";
  }
  if (severity === "warn") {
    return "border-sp-warning-text/40 bg-sp-warning-bg text-sp-warning-text";
  }
  if (severity === "pass") {
    return "border-sp-success-text/40 bg-sp-success-bg text-sp-success-text";
  }
  return "border-sp-line bg-sp-surface text-sp-text-secondary";
}

function SeverityIcon({
  severity,
  className,
}: {
  severity: InsarTsInvariantSeverity | InsarTsAuditStatus;
  className?: string;
}) {
  if (severity === "fail") return <XCircle className={cn("h-3.5 w-3.5 shrink-0", className)} />;
  if (severity === "warn") {
    return <AlertTriangle className={cn("h-3.5 w-3.5 shrink-0", className)} />;
  }
  if (severity === "pass") {
    return <CheckCircle2 className={cn("h-3.5 w-3.5 shrink-0", className)} />;
  }
  return <Info className={cn("h-3.5 w-3.5 shrink-0", className)} />;
}

export interface InsarInvariantBadgesProps {
  flags: readonly InsarTsInvariantFlag[];
  auditResult?: InsarTsAuditInvariantsResponse | null;
  workspaceSummary?: InsarTsWorkspaceSummaryResponse | null;
  auditLoading?: boolean;
  auditError?: string | null;
  onRunAudit?: () => void;
  className?: string;
}

export function InsarInvariantBadges({
  flags,
  auditResult = null,
  workspaceSummary = null,
  auditLoading = false,
  auditError = null,
  onRunAudit,
  className,
}: InsarInvariantBadgesProps) {
  const { t } = useI18n();
  const [expanded, setExpanded] = useState(false);
  const lastAuditRef = useRef<InsarTsAuditInvariantsResponse | null>(null);
  const hadFailFlagRef = useRef(false);

  // Auto-expand once whenever a new audit result arrives so users can still collapse Hide Details afterwards.
  useEffect(() => {
    if (auditResult !== null && auditResult !== lastAuditRef.current) {
      lastAuditRef.current = auditResult;
      setExpanded(true);
    } else if (auditResult === null) {
      lastAuditRef.current = null;
    }
  }, [auditResult]);

  useEffect(() => {
    const hasFail = flags.some((f) => f.severity === "fail");
    if (hasFail && !hadFailFlagRef.current) {
      setExpanded(true);
    }
    hadFailFlagRef.current = hasFail;
  }, [flags]);

  const hasActionable = flags.some((f) => f.severity === "fail" || f.severity === "warn");
  const showDetails = expanded;
  const auditClean =
    auditResult !== null &&
    auditResult.fail_count === 0 &&
    auditResult.warn_count === 0 &&
    flags.length === 0;

  const severityLabel = (sev: InsarTsInvariantSeverity | InsarTsAuditStatus) => {
    if (sev === "fail") return t("panels.hyp3.tsInvariantSeverityFail");
    if (sev === "warn") return t("panels.hyp3.tsInvariantSeverityWarn");
    if (sev === "pass") return t("panels.hyp3.tsInvariantSeverityPass");
    return t("panels.hyp3.tsInvariantSeverityInfo");
  };

  const formatFilesPresent = (summary: InsarTsWorkspaceSummaryResponse): string => {
    const f = summary.files_present;
    const present = [
      f.velocity_h5 ? "velocity.h5" : null,
      f.timeseries_h5 ? "timeseries.h5" : null,
      f.timeseries_base_h5 ? "timeseries_base.h5" : null,
      f.temporal_coherence_h5 ? "temporalCoherence.h5" : null,
      f.mask_h5 ? "maskTempCoh.h5" : null,
      f.geometry_h5 ? "geometryGeo.h5" : null,
    ].filter((x): x is string => x !== null);
    return present.length > 0 ? present.join(", ") : "--";
  };

  return (
    <div
      data-testid="insar-invariant-badge-bar"
      className={cn(
        "rounded-sp-sm border border-sp-line bg-sp-surface/60 px-2.5 py-2 space-y-2",
        className,
      )}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5 min-w-0">
          <span className="inline-flex items-center gap-1 text-xs font-medium text-sp-text-secondary whitespace-nowrap">
            <ShieldCheck className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" strokeWidth={1.75} />
            {t("panels.hyp3.tsInvariantBarLabel")}
          </span>

          {flags.length === 0 ? (
            auditError ? (
              <span
                data-testid="insar-invariant-unavailable"
                className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-danger-strong/40 bg-sp-danger-bg px-2 py-0.5 text-xs font-medium text-sp-danger-text"
              >
                <XCircle className="h-3 w-3 shrink-0" />
                {t("panels.hyp3.tsInvariantUnavailable")}
              </span>
            ) : auditClean ? (
              <span
                data-testid="insar-invariant-all-clean"
                className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-success-text/30 bg-sp-success-bg px-2 py-0.5 text-xs font-medium text-sp-success-text"
              >
                <CheckCircle2 className="h-3 w-3 shrink-0" />
                {t("panels.hyp3.tsInvariantAllClean")}
              </span>
            ) : (
              <span
                data-testid="insar-invariant-unchecked"
                className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text-muted"
              >
                <Info className="h-3 w-3 shrink-0" />
                {t("panels.hyp3.tsInvariantUnchecked")}
              </span>
            )
          ) : (
            flags.map((flag, idx) => {
              const labelMeta = INVARIANT_LABEL_KEYS[flag.code];
              const title = labelMeta ? t(labelMeta.title) : flag.code;
              return (
                <button
                  key={`${flag.code}-${idx}`}
                  type="button"
                  data-testid={`insar-invariant-badge-${flag.code}`}
                  data-severity={flag.severity}
                  onClick={() => setExpanded(true)}
                  title={localizeInvariantMessage(flag.code, flag.message, t) || flag.message}
                  className={cn(
                    "inline-flex items-center gap-1 rounded-sp-sm border px-2 py-0.5 text-xs font-medium cursor-pointer transition-opacity hover:opacity-90",
                    severityClasses(flag.severity),
                  )}
                >
                  <SeverityIcon severity={flag.severity} className="h-3 w-3" />
                  <span className="font-mono text-xs">{flag.code}</span>
                  <span className="hidden sm:inline">{title}</span>
                </button>
              );
            })
          )}
        </div>

        <div className="flex flex-wrap items-center gap-1.5 shrink-0">
          {(flags.length > 0 || auditResult || workspaceSummary) && (
            <button
              type="button"
              data-testid="insar-invariant-toggle-details-btn"
              onClick={() => setExpanded((prev) => !prev)}
              aria-expanded={showDetails}
              className="eo-settings-btn-secondary h-6 px-2 text-xs"
            >
              {showDetails ? (
                <>
                  <ChevronUp className="h-3 w-3" />
                  <span>{t("panels.hyp3.tsInvariantHideDetails")}</span>
                </>
              ) : (
                <>
                  <ChevronDown className="h-3 w-3" />
                  <span>
                    {t("panels.hyp3.tsInvariantShowDetails", {
                      count: String(auditResult?.checks.length ?? flags.length),
                    })}
                  </span>
                </>
              )}
            </button>
          )}

          {onRunAudit && (
            <button
              type="button"
              data-testid="insar-ts-run-audit-btn"
              disabled={auditLoading}
              onClick={onRunAudit}
              className={cn(
                "eo-settings-btn-secondary h-6 px-2.5 text-xs disabled:opacity-50",
                hasActionable && "border-sp-warning-text/40 text-sp-warning-text",
              )}
            >
              {auditLoading ? (
                <>
                  <Loader2 className="h-3 w-3 animate-spin" />
                  <span>{t("panels.hyp3.tsAuditRunningBtn")}</span>
                </>
              ) : (
                <>
                  <ShieldCheck className="h-3 w-3" strokeWidth={1.75} />
                  <span>{t("panels.hyp3.tsAuditRunBtn")}</span>
                </>
              )}
            </button>
          )}
        </div>
      </div>

      {auditError && (
        <div
          role="alert"
          data-testid="insar-ts-audit-error"
          className="rounded-sp-sm border border-sp-danger-strong/40 bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
        >
          {auditError}
        </div>
      )}

      {showDetails && (
        <div
          data-testid="insar-invariant-details-panel"
          className="space-y-2 border-t border-sp-line pt-2"
        >
          {workspaceSummary && (
            <div
              data-testid="insar-workspace-summary-card"
              className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 gap-2 rounded-sp-sm border border-sp-line bg-sp-card p-2 text-xs"
            >
              <div className="min-w-0">
                <div className="text-sp-text-muted">{t("panels.hyp3.tsSummaryGridLabel")}</div>
                <div className="font-mono tabular-nums text-sp-text">
                  {workspaceSummary.grid.n_rows} × {workspaceSummary.grid.n_cols}
                  {workspaceSummary.grid.crs_epsg != null
                    ? ` · EPSG:${workspaceSummary.grid.crs_epsg}`
                    : ""}
                </div>
              </div>
              <div className="min-w-0">
                <div className="text-sp-text-muted">{t("panels.hyp3.tsSummaryEpochsLabel")}</div>
                <div className="font-mono tabular-nums text-sp-text">
                  {workspaceSummary.temporal.epoch_count}
                  {isFiniteNumber(workspaceSummary.temporal.span_years)
                    ? ` · ${workspaceSummary.temporal.span_years.toFixed(2)} yr`
                    : ""}
                </div>
              </div>
              <div className="min-w-0">
                <div className="text-sp-text-muted">{t("panels.hyp3.tsSummaryRefLabel")}</div>
                <div className="font-mono tabular-nums text-sp-text truncate">
                  {workspaceSummary.reference_pixel.row != null &&
                  workspaceSummary.reference_pixel.col != null
                    ? `(${workspaceSummary.reference_pixel.row}, ${workspaceSummary.reference_pixel.col})`
                    : "--"}
                </div>
              </div>
              <div className="min-w-0">
                <div className="text-sp-text-muted">
                  {t("panels.hyp3.tsSummaryValidRatioLabel")}
                </div>
                <div className="font-mono tabular-nums text-sp-text">
                  {(workspaceSummary.velocity_stats_mm_yr.valid_ratio * 100).toFixed(1)}%
                </div>
              </div>
              <div className="min-w-0">
                <div className="text-sp-text-muted">
                  {t("panels.hyp3.tsSummaryVelRangeLabel")}
                </div>
                <div className="font-mono tabular-nums text-sp-text">
                  {isFiniteNumber(workspaceSummary.velocity_stats_mm_yr.p2) &&
                  isFiniteNumber(workspaceSummary.velocity_stats_mm_yr.p98)
                    ? `${workspaceSummary.velocity_stats_mm_yr.p2.toFixed(1)} .. ${workspaceSummary.velocity_stats_mm_yr.p98.toFixed(1)}`
                    : "--"}
                </div>
              </div>
              <div className="min-w-0">
                <div className="text-sp-text-muted">{t("panels.hyp3.tsSummaryCohP50Label")}</div>
                <div className="font-mono tabular-nums text-sp-text">
                  {isFiniteNumber(workspaceSummary.temporal_coherence_stats.p50)
                    ? workspaceSummary.temporal_coherence_stats.p50.toFixed(3)
                    : "--"}
                </div>
              </div>
              <div className="col-span-2 sm:col-span-3 lg:col-span-6 text-sp-text-muted truncate">
                {t("panels.hyp3.tsSummaryFilesLabel")}:{" "}
                <span className="font-mono text-sp-text-secondary">
                  {formatFilesPresent(workspaceSummary)}
                </span>
              </div>
            </div>
          )}

          {auditResult ? (
            <div data-testid="insar-audit-checklist" className="space-y-1.5">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <span className="font-semibold text-sp-text">{t("panels.hyp3.tsAuditTitle")}</span>
                <span
                  data-testid="insar-audit-summary-counts"
                  className={cn(
                    "rounded-sp-sm border px-2 py-0.5 font-mono text-xs tabular-nums",
                    severityClasses(auditResult.overall_status),
                  )}
                >
                  {t("panels.hyp3.tsAuditSummaryLabel", {
                    pass: String(auditResult.pass_count),
                    info: String(auditResult.info_count),
                    warn: String(auditResult.warn_count),
                    fail: String(auditResult.fail_count),
                  })}
                </span>
              </div>
              <ul className="space-y-1">
                {auditResult.checks.map((chk) => {
                  const labelMeta = INVARIANT_LABEL_KEYS[chk.code];
                  return (
                    <li
                      key={chk.code}
                      data-testid={`insar-audit-check-${chk.code}`}
                      data-status={chk.status}
                      className={cn(
                        "rounded-sp-sm border px-2.5 py-1.5 text-xs space-y-0.5",
                        severityClasses(chk.status),
                      )}
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <span className="inline-flex items-center gap-1.5 font-medium">
                          <SeverityIcon severity={chk.status} />
                          <span className="font-mono text-xs">{chk.code}</span>
                          <span>{labelMeta ? t(labelMeta.title) : chk.name}</span>
                        </span>
                        <span className="font-mono text-xs uppercase">
                          {severityLabel(chk.status)}
                        </span>
                      </div>
                      <p className="opacity-90" title={chk.message || undefined}>
                        {localizeInvariantMessage(chk.code, chk.message, t) ||
                          (labelMeta ? t(labelMeta.desc) : "")}
                      </p>
                      {(chk.measured_value !== undefined || chk.threshold !== undefined) && (
                        <div className="flex flex-wrap gap-x-4 gap-y-0.5 font-mono text-xs opacity-85">
                          {chk.measured_value !== undefined && (
                            <span title={formatRawInvariantValue(chk.measured_value)}>
                              {t("panels.hyp3.tsInvariantMeasuredLabel")}:{" "}
                              {localizeInvariantValue(chk.code, "measured", chk.measured_value, t)}
                            </span>
                          )}
                          {chk.threshold !== undefined && (
                            <span title={formatRawInvariantValue(chk.threshold)}>
                              {t("panels.hyp3.tsInvariantThresholdLabel")}:{" "}
                              {localizeInvariantValue(chk.code, "threshold", chk.threshold, t)}
                            </span>
                          )}
                        </div>
                      )}
                      {chk.remediation && (
                        <div className="text-xs font-medium" title={chk.remediation}>
                          {t("panels.hyp3.tsInvariantRemediationLabel")}:{" "}
                          {localizeInvariantRemediation(chk.code, chk.remediation, t)}
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            </div>
          ) : (
            <ul className="space-y-1">
              {flags.map((flag, idx) => {
                const labelMeta = INVARIANT_LABEL_KEYS[flag.code];
                return (
                  <li
                    key={`${flag.code}-detail-${idx}`}
                    data-testid={`insar-invariant-detail-${flag.code}`}
                    className={cn(
                      "rounded-sp-sm border px-2.5 py-1.5 text-xs space-y-0.5",
                      severityClasses(flag.severity),
                    )}
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-1.5 font-medium">
                        <SeverityIcon severity={flag.severity} />
                        <span className="font-mono text-xs">{flag.code}</span>
                        <span>{labelMeta ? t(labelMeta.title) : flag.code}</span>
                      </span>
                      <span className="font-mono text-xs uppercase">
                        {severityLabel(flag.severity)}
                      </span>
                    </div>
                    <p className="opacity-90" title={flag.message || undefined}>
                      {localizeInvariantMessage(flag.code, flag.message, t)}
                    </p>
                    {(flag.measured_value !== undefined || flag.threshold !== undefined) && (
                      <div className="flex flex-wrap gap-x-4 gap-y-0.5 font-mono text-xs opacity-85">
                        {flag.measured_value !== undefined && (
                          <span title={formatRawInvariantValue(flag.measured_value)}>
                            {t("panels.hyp3.tsInvariantMeasuredLabel")}:{" "}
                            {localizeInvariantValue(flag.code, "measured", flag.measured_value, t)}
                          </span>
                        )}
                        {flag.threshold !== undefined && (
                          <span title={formatRawInvariantValue(flag.threshold)}>
                            {t("panels.hyp3.tsInvariantThresholdLabel")}:{" "}
                            {localizeInvariantValue(flag.code, "threshold", flag.threshold, t)}
                          </span>
                        )}
                      </div>
                    )}
                    {flag.remediation && (
                      <div className="text-xs font-medium" title={flag.remediation}>
                        {t("panels.hyp3.tsInvariantRemediationLabel")}:{" "}
                        {localizeInvariantRemediation(flag.code, flag.remediation, t)}
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
