//! Runtime error-prescription lookup and deterministic tool-failure enrichment.
//!
//! Embeds `contracts/v3/error-prescriptions.v1.json` at compile time so failed
//! tool results attach deterministic recovery guidance at zero LLM cost.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

const PRESCRIPTIONS_JSON: &str = include_str!("../../../contracts/v3/error-prescriptions.v1.json");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorPrescription {
    pub code: String,
    pub error_class: String,
    pub retryable: bool,
    pub user_guidance: String,
    pub agent_next_step: String,
    pub action_route: String,
}

#[derive(Debug, Deserialize)]
struct ErrorPrescriptionRegistryFile {
    prescriptions: Vec<ErrorPrescription>,
}

struct RegistryIndex {
    all: Vec<ErrorPrescription>,
    by_code: HashMap<String, usize>,
}

static REGISTRY: OnceLock<RegistryIndex> = OnceLock::new();

fn registry() -> &'static RegistryIndex {
    REGISTRY.get_or_init(|| {
        let parsed: ErrorPrescriptionRegistryFile = serde_json::from_str(PRESCRIPTIONS_JSON)
            .unwrap_or(ErrorPrescriptionRegistryFile {
                prescriptions: Vec::new(),
            });
        let mut by_code = HashMap::with_capacity(parsed.prescriptions.len());
        for (idx, entry) in parsed.prescriptions.iter().enumerate() {
            if !entry.code.trim().is_empty() {
                by_code.insert(entry.code.to_ascii_uppercase(), idx);
            }
        }
        RegistryIndex {
            all: parsed.prescriptions,
            by_code,
        }
    })
}

/// Returns all embedded error prescriptions in contract order.
pub fn all_error_prescriptions() -> &'static [ErrorPrescription] {
    &registry().all
}

/// Looks up a deterministic recovery prescription by canonical error code.
pub fn lookup_error_prescription(code: &str) -> Option<&'static ErrorPrescription> {
    let key = code.trim().to_ascii_uppercase();
    if key.is_empty() {
        return None;
    }
    let reg = registry();
    reg.by_code.get(&key).and_then(|&idx| reg.all.get(idx))
}

/// Infers a canonical prescription code from an arbitrary error string or detail.
///
/// Checks exact embedded codes first (token-delimited), then recognizes known
/// upstream failure signatures such as Copernicus CDS HTTP 403 licence-acceptance
/// errors (`CDS_LICENCE_NOT_ACCEPTED`).
pub fn infer_error_code_from_text(text: &str) -> Option<&'static str> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(p) = lookup_error_prescription(trimmed) {
        return Some(p.code.as_str());
    }
    let reg = registry();
    // Scan uppercase identifier-like tokens in the error text.
    for token in trimmed.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        if token.len() < 4 {
            continue;
        }
        let upper = token.to_ascii_uppercase();
        if let Some(&idx) = reg.by_code.get(&upper) {
            return Some(reg.all[idx].code.as_str());
        }
    }

    let lower = trimmed.to_ascii_lowercase();
    let mentions_cds = lower.contains("cds.climate.copernicus")
        || lower.contains("cdsapi")
        || lower.contains("copernicus climate")
        || lower.contains("required licences")
        || lower.contains("required licenses");
    let mentions_licence = lower.contains("licence") || lower.contains("license");
    let mentions_not_accepted = lower.contains("not accepted")
        || lower.contains("accept the")
        || lower.contains("terms of use")
        || lower.contains("403");
    if mentions_cds && mentions_licence && mentions_not_accepted {
        return Some("CDS_LICENCE_NOT_ACCEPTED");
    }

    None
}

fn is_failure_payload(obj: &serde_json::Map<String, Value>) -> bool {
    if obj.get("ok").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    if obj.get("ok").and_then(Value::as_bool) == Some(false) {
        return true;
    }
    if obj
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|s| matches!(s, "failed" | "error" | "denied"))
    {
        return true;
    }
    if obj.get("error").is_some_and(|v| match v {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.trim().is_empty(),
        _ => true,
    }) {
        return true;
    }
    if obj.get("is_error").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    false
}

fn extract_prescription_from_object(
    obj: &serde_json::Map<String, Value>,
) -> Option<&'static ErrorPrescription> {
    // 1. Direct code fields first.
    for key in ["code", "error_code"] {
        if let Some(raw) = obj.get(key).and_then(Value::as_str) {
            if let Some(p) = lookup_error_prescription(raw) {
                return Some(p);
            }
        }
    }
    if let Some(nested_err) = obj.get("error").and_then(Value::as_object) {
        for key in ["code", "error_code"] {
            if let Some(raw) = nested_err.get(key).and_then(Value::as_str) {
                if let Some(p) = lookup_error_prescription(raw) {
                    return Some(p);
                }
            }
        }
    }

    // 2. Infer from textual failure details (e.g. "GEE_EMPTY_COLLECTION: ...", CDS 403).
    for key in ["error", "detail", "message", "message_zh", "reason"] {
        if let Some(text) = obj.get(key).and_then(Value::as_str) {
            if let Some(code) = infer_error_code_from_text(text) {
                if let Some(p) = lookup_error_prescription(code) {
                    return Some(p);
                }
            }
        }
    }
    if let Some(nested_err) = obj.get("error").and_then(Value::as_object) {
        for key in ["detail", "message", "message_zh"] {
            if let Some(text) = nested_err.get(key).and_then(Value::as_str) {
                if let Some(code) = infer_error_code_from_text(text) {
                    if let Some(p) = lookup_error_prescription(code) {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

/// Deterministically attaches a `prescription` recovery object to failed tool
/// results when a registered error code is present or unambiguously inferred.
///
/// Successful tool payloads (`ok: true`, or non-error objects) are returned
/// unchanged so zero extra tokens are spent on healthy calls.
pub fn enrich_tool_result_with_prescription(mut result: Value) -> Value {
    let Some(obj) = result.as_object_mut() else {
        return result;
    };
    if obj.contains_key("prescription") || !is_failure_payload(obj) {
        return result;
    }
    if let Some(p) = extract_prescription_from_object(obj) {
        obj.insert(
            "prescription".to_owned(),
            json!({
                "code": p.code,
                "error_class": p.error_class,
                "retryable": p.retryable,
                "user_guidance": p.user_guidance,
                "agent_next_step": p.agent_next_step,
                "action_route": p.action_route,
            }),
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_registry_loads_all_prescriptions_including_new_cds_cdse_usgs_codes() {
        let all = all_error_prescriptions();
        assert!(
            all.len() >= 48,
            "expected >= 48 prescriptions, got {}",
            all.len()
        );

        for required in [
            "DL002",
            "DL004",
            "CDS_LICENCE_NOT_ACCEPTED",
            "CDSE_ODATA_HTTP_SERVER",
            "CDSE_OAUTH_TRANSPORT_FAILED",
            "USGS_M2M_RATE_LIMITED",
            "USGS_M2M_TIMEOUT",
            "USGS_M2M_TRANSPORT_FAILED",
            "GEE_EMPTY_COLLECTION",
            "GEO_COMPUTE_ALL_NODATA",
        ] {
            let entry = lookup_error_prescription(required)
                .unwrap_or_else(|| panic!("missing embedded prescription {required}"));
            assert_eq!(entry.code, required);
            assert!(!entry.user_guidance.trim().is_empty());
            assert!(!entry.agent_next_step.trim().is_empty());
        }

        // Case-insensitive lookup and miss handling
        assert_eq!(
            lookup_error_prescription("  cds_licence_not_accepted ").map(|p| p.code.as_str()),
            Some("CDS_LICENCE_NOT_ACCEPTED")
        );
        assert!(lookup_error_prescription("NON_EXISTENT_ERROR_CODE").is_none());
    }

    #[test]
    fn infer_detects_prefixed_codes_and_cds_403_licence_messages() {
        assert_eq!(
            infer_error_code_from_text("GEE_EMPTY_COLLECTION: no images matched"),
            Some("GEE_EMPTY_COLLECTION")
        );
        assert_eq!(
            infer_error_code_from_text(
                "403 Client Error: required licences not accepted on cds.climate.copernicus.eu"
            ),
            Some("CDS_LICENCE_NOT_ACCEPTED")
        );
        assert_eq!(infer_error_code_from_text("all operations succeeded"), None);
    }

    #[test]
    fn enrich_attaches_prescription_to_failures_and_leaves_success_untouched() {
        let failed = json!({
            "ok": false,
            "code": "DL004",
            "message": "auth rejected"
        });
        let enriched = enrich_tool_result_with_prescription(failed);
        assert_eq!(enriched["prescription"]["code"], "DL004");
        assert_eq!(enriched["prescription"]["error_class"], "auth");
        assert_eq!(enriched["prescription"]["retryable"], false);
        assert_eq!(
            enriched["prescription"]["action_route"],
            "settings_credentials"
        );

        // Inference from detail text on tool_denied payload
        let denied = json!({
            "error": "tool_denied",
            "code": "AGENT_SERVICE_REFUSED",
            "detail": "USGS_M2M_RATE_LIMITED: upstream throttled"
        });
        let enriched_denied = enrich_tool_result_with_prescription(denied);
        assert_eq!(
            enriched_denied["prescription"]["code"],
            "USGS_M2M_RATE_LIMITED"
        );
        assert_eq!(enriched_denied["prescription"]["retryable"], true);

        // Healthy success payload must remain untouched, even if carrying empty/false error fields
        let ok_payload = json!({
            "ok": true,
            "code": "DL004",
            "error": "",
            "items": []
        });
        let untouched = enrich_tool_result_with_prescription(ok_payload.clone());
        assert_eq!(untouched, ok_payload);
        assert!(untouched.get("prescription").is_none());

        let ok_false_err = json!({
            "ok": true,
            "error": false,
            "detail": "DL004"
        });
        assert!(enrich_tool_result_with_prescription(ok_false_err)
            .get("prescription")
            .is_none());

        let non_err_empty_str = json!({
            "status": "ok",
            "error": "",
            "code": "DL004"
        });
        assert!(enrich_tool_result_with_prescription(non_err_empty_str)
            .get("prescription")
            .is_none());
    }
}
