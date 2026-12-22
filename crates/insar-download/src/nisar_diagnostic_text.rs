//! Allowlist-only NISAR inventory diagnostics.
//!
//! Diagnostics built from an opened HDF5 file or a remote object can carry
//! attacker-controlled text (identity attributes, object names, error
//! strings). They end up in the persisted task error, so they must never echo
//! raw strings, URLs, filesystem or object paths, query strings or tokens.
//!
//! Two layers protect the Store:
//! 1. producers build diagnostics from field NAMES plus values that pass a
//!    strict validator (`safe_*` helpers below), and
//! 2. [`sanitize_persisted_diagnostic`] is a last-resort word filter applied
//!    before anything is handed to persistence.

#![cfg_attr(not(test), allow(dead_code))]

/// Longest diagnostic text handed to persistence, in characters.
pub(crate) const MAX_PERSISTED_DIAGNOSTIC_CHARS: usize = 240;
const MAX_WORD_CHARS: usize = 64;
const REDACTED: &str = "<redacted>";
const SENSITIVE_MARKERS: [&str; 8] = [
    "token",
    "secret",
    "password",
    "bearer",
    "authorization",
    "signature",
    "credential",
    "cookie",
];

/// Identity fields whose NAME may appear in a diagnostic.
const IDENTITY_FIELD_NAMES: [&str; 6] = [
    "missionId",
    "granuleId",
    "productType",
    "productLevel",
    "radarBand",
    "productSpecificationVersion",
];

const KNOWN_MISSION_IDS: [&str; 1] = ["NISAR"];
const KNOWN_PRODUCT_TYPES: [&str; 8] = [
    "RSLC", "RIFG", "RUNW", "GSLC", "GCOV", "GOFF", "GUNW", "ROFF",
];
const KNOWN_PRODUCT_LEVELS: [&str; 3] = ["L0", "L1", "L2"];
const KNOWN_RADAR_BANDS: [&str; 2] = ["L", "S"];

/// A dotted numeric version such as `1.6.0` (one to four components).
pub(crate) fn safe_version(value: &str) -> Option<&str> {
    let parts: Vec<&str> = value.split('.').collect();
    let valid = (1..=4).contains(&parts.len())
        && parts.iter().all(|part| {
            (1..=6).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit())
        });
    valid.then_some(value)
}

/// A NISAR frequency label: exactly `A` or `B`.
pub(crate) fn safe_frequency_label(value: &str) -> Option<&str> {
    matches!(value, "A" | "B").then_some(value)
}

/// Render one identity value for a diagnostic: the validated value when the
/// field's value domain is known and the value is inside it, otherwise a
/// fixed placeholder. A granule identifier is never echoed.
pub(crate) fn safe_identity_value(field: &str, value: &str) -> String {
    let allowed = match field {
        "missionId" => KNOWN_MISSION_IDS.contains(&value),
        "productType" => KNOWN_PRODUCT_TYPES.contains(&value),
        "productLevel" => KNOWN_PRODUCT_LEVELS.contains(&value),
        "radarBand" => KNOWN_RADAR_BANDS.contains(&value),
        "productSpecificationVersion" => safe_version(value).is_some(),
        _ => false,
    };
    if allowed {
        value.to_owned()
    } else {
        "<unrecognised>".to_owned()
    }
}

/// Diagnostic for an identity field mismatch. The field name must be one of
/// the fixed identity names; anything else collapses to a generic label.
pub(crate) fn identity_mismatch_diagnostic(field: &str, expected: &str, actual: &str) -> String {
    let name = IDENTITY_FIELD_NAMES
        .iter()
        .find(|candidate| **candidate == field)
        .copied()
        .unwrap_or("unknownIdentityField");
    if name == "granuleId" {
        return "granuleId mismatch".to_owned();
    }
    format!(
        "{name} mismatch: expected {}, actual {}",
        safe_identity_value(field, expected),
        safe_identity_value(field, actual)
    )
}

fn word_is_safe(word: &str) -> bool {
    if word.is_empty() || word.len() > MAX_WORD_CHARS {
        return false;
    }
    if !word.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'_' | b'.' | b'=' | b',' | b';' | b':' | b'(' | b')' | b'<' | b'>' | b'-'
            )
    }) {
        return false;
    }
    let lower = word.to_ascii_lowercase();
    // `://` cannot occur (no `/` allowed), but a bare scheme or a drive
    // prefix still reveals a location.
    if lower.starts_with("http") && lower.contains(':') {
        return false;
    }
    if word.len() >= 2 && word.as_bytes()[1] == b':' && word.as_bytes()[0].is_ascii_alphabetic() {
        return false;
    }
    if lower.starts_with("eyj") || has_token_like_run(word) {
        return false;
    }
    !SENSITIVE_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

/// A long alphanumeric run that mixes letters and digits (or is extremely
/// long) looks like a credential, hash or identifier, never a diagnostic word.
fn has_token_like_run(word: &str) -> bool {
    word.split(|character: char| !character.is_ascii_alphanumeric())
        .any(|run| {
            let has_digit = run.bytes().any(|byte| byte.is_ascii_digit());
            let has_letter = run.bytes().any(|byte| byte.is_ascii_alphabetic());
            (run.len() >= 16 && has_digit && has_letter) || run.len() >= 40
        })
}

/// Last-resort filter applied before a diagnostic reaches persistence. It
/// keeps short plain words and replaces everything else (anything with a
/// slash, quote, `?`, `&`, `%`, `@`, non-ASCII byte, over-long word or a
/// credential-looking marker) with a fixed placeholder, then truncates.
pub(crate) fn sanitize_persisted_diagnostic(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        if word_is_safe(word) {
            out.push_str(word);
        } else {
            out.push_str(REDACTED);
        }
        if out.chars().count() >= MAX_PERSISTED_DIAGNOSTIC_CHARS {
            break;
        }
    }
    out.chars().take(MAX_PERSISTED_DIAGNOSTIC_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOSTILE: [&str; 6] = [
        "https://example.invalid/a/b?token=abc123SECRET&X-Amz-Signature=zzz",
        "/Users/someone/Library/data/granule.h5",
        "s3://bucket-name/prefix/object.h5?versionId=1",
        "C:\\Users\\someone\\granule.h5",
        "Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig",
        "NISAR_L1_PR_RSLC_005_036_A_019_2005_DHDH_A_20251111T000000_20251111T000000_P05036_N_F_J_001",
    ];

    #[test]
    fn version_and_label_validators_reject_free_text() {
        assert_eq!(safe_version("1.6.0"), Some("1.6.0"));
        assert_eq!(safe_version("1.0.20"), Some("1.0.20"));
        assert_eq!(safe_version("1.6.0?token=x"), None);
        assert_eq!(safe_version("v1.6"), None);
        assert_eq!(safe_version(""), None);
        assert_eq!(safe_frequency_label("A"), Some("A"));
        assert_eq!(safe_frequency_label("B"), Some("B"));
        assert_eq!(safe_frequency_label("AB"), None);
        assert_eq!(safe_frequency_label("/Users/x"), None);
    }

    #[test]
    fn identity_mismatch_never_echoes_hostile_values() {
        for hostile in HOSTILE {
            for field in IDENTITY_FIELD_NAMES {
                let text = identity_mismatch_diagnostic(field, "NISAR", hostile);
                for needle in ["http", "token", "/Users", "s3:", "Bearer", "C:", "P05036"] {
                    assert!(
                        !text.contains(needle),
                        "{field}: {needle:?} leaked into {text:?}"
                    );
                }
                assert!(text.len() < 120, "{text}");
            }
        }
        let long = "A".repeat(10_000);
        assert!(identity_mismatch_diagnostic("radarBand", "L", &long).len() < 120);
        assert_eq!(
            identity_mismatch_diagnostic("productSpecificationVersion", "1.6.0", "1.5.0"),
            "productSpecificationVersion mismatch: expected 1.6.0, actual 1.5.0"
        );
        assert_eq!(
            identity_mismatch_diagnostic("radarBand", "L", "S"),
            "radarBand mismatch: expected L, actual S"
        );
        assert_eq!(
            identity_mismatch_diagnostic("not-a-field https://x?token=1", "a", "b"),
            "unknownIdentityField mismatch: expected <unrecognised>, actual <unrecognised>"
        );
    }

    #[test]
    fn persisted_filter_redacts_urls_paths_tokens_and_long_text() {
        for hostile in HOSTILE {
            let text = format!("inventory read error (MetadataInvalid): detail={hostile} tail");
            let cleaned = sanitize_persisted_diagnostic(&text);
            for needle in [
                "http", "token", "/Users", "s3:", "Bearer", "C:", "Amz", "P05036", "eyJ",
            ] {
                assert!(
                    !cleaned.contains(needle),
                    "{needle:?} survived in {cleaned:?}"
                );
            }
            assert!(cleaned.contains("inventory read error (MetadataInvalid):"));
        }
        let long = format!("x {}", "Z".repeat(5_000));
        let cleaned = sanitize_persisted_diagnostic(&long);
        assert!(!cleaned.contains("ZZZZ"));
        let many = vec!["word"; 500].join(" ");
        assert!(
            sanitize_persisted_diagnostic(&many).chars().count() <= MAX_PERSISTED_DIAGNOSTIC_CHARS
        );
        // Plain structured diagnostics pass through unchanged.
        let plain = "stage=identification.validate_identity_field productSpecificationVersion mismatch: expected 1.6.0, actual 1.5.0";
        assert_eq!(sanitize_persisted_diagnostic(plain), plain);
    }
}
