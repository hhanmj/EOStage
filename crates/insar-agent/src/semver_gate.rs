//! Pure-Rust zero-dependency SemVer 2.0.0 parser, comparator, and host version
//! gating for declarative EOStage skill packs.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Canonical API version supported by this EOStage host build for skill packs.
pub const SKILL_PACK_API_VERSION_V1: &str = "eostage.skill-pack.v1";

const MAX_SEMVER_BYTES: usize = 128;
const MAX_PRERELEASE_IDENTS: usize = 16;

/// Errors raised when parsing a strict SemVer 2.0.0 version string.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SemVerError {
    #[error("SEMVER_EMPTY: version string is empty")]
    Empty,
    #[error("SEMVER_TOO_LONG: version string exceeds {MAX_SEMVER_BYTES} bytes")]
    TooLong,
    #[error("SEMVER_INVALID_FORMAT: {0}")]
    InvalidFormat(String),
    #[error("SEMVER_LEADING_ZERO: numeric component '{0}' must not have leading zeros")]
    LeadingZero(String),
    #[error("SEMVER_NUMERIC_OVERFLOW: numeric component '{0}' overflows u64")]
    NumericOverflow(String),
    #[error("SEMVER_INVALID_PRERELEASE: {0}")]
    InvalidPreRelease(String),
}

/// One dot-separated SemVer 2.0.0 pre-release identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreIdent {
    /// All-ASCII-digit identifier without leading zeros (except `"0"`).
    Numeric(u64),
    /// Non-empty `[0-9A-Za-z-]+` identifier containing at least one letter or hyphen.
    AlphaNumeric(String),
}

impl PreIdent {
    fn parse(raw: &str) -> Result<Self, SemVerError> {
        if raw.is_empty() {
            return Err(SemVerError::InvalidPreRelease(
                "empty pre-release identifier".to_owned(),
            ));
        }
        if !raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(SemVerError::InvalidPreRelease(format!(
                "invalid character in pre-release identifier '{raw}'"
            )));
        }
        if raw.bytes().all(|b| b.is_ascii_digit()) {
            if raw.len() > 1 && raw.starts_with('0') {
                return Err(SemVerError::LeadingZero(raw.to_owned()));
            }
            let value = raw
                .parse::<u64>()
                .map_err(|_| SemVerError::NumericOverflow(raw.to_owned()))?;
            Ok(Self::Numeric(value))
        } else {
            Ok(Self::AlphaNumeric(raw.to_owned()))
        }
    }
}

impl Ord for PreIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::AlphaNumeric(a), Self::AlphaNumeric(b)) => a.as_bytes().cmp(b.as_bytes()),
            // SemVer 2.0.0 §11.4.3: numeric identifiers always have lower precedence
            // than non-numeric identifiers.
            (Self::Numeric(_), Self::AlphaNumeric(_)) => Ordering::Less,
            (Self::AlphaNumeric(_), Self::Numeric(_)) => Ordering::Greater,
        }
    }
}

impl PartialOrd for PreIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PreIdent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Numeric(n) => write!(f, "{n}"),
            Self::AlphaNumeric(s) => f.write_str(s),
        }
    }
}

/// Strict SemVer 2.0.0 version (`major.minor.patch` with optional `-prerelease`).
///
/// Build metadata (`+...`) is intentionally rejected so every version string has
/// a single unambiguous representation for host compatibility gating and
/// canonical manifest digests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<Vec<PreIdent>>,
}

impl SemVer {
    /// Parse a strict `major.minor.patch[-prerelease]` SemVer 2.0.0 string.
    pub fn parse(input: &str) -> Result<Self, SemVerError> {
        if input.is_empty() {
            return Err(SemVerError::Empty);
        }
        if input.len() > MAX_SEMVER_BYTES {
            return Err(SemVerError::TooLong);
        }
        if input
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return Err(SemVerError::InvalidFormat(
                "version must not contain whitespace or control characters".to_owned(),
            ));
        }
        if input.contains('+') {
            return Err(SemVerError::InvalidFormat(
                "build metadata ('+') is not permitted in strict host/pack versions".to_owned(),
            ));
        }

        let (core, pre_raw) = match input.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (input, None),
        };

        let mut core_parts = core.split('.');
        let major_s = core_parts.next().ok_or_else(|| {
            SemVerError::InvalidFormat("missing major version component".to_owned())
        })?;
        let minor_s = core_parts.next().ok_or_else(|| {
            SemVerError::InvalidFormat("missing minor version component".to_owned())
        })?;
        let patch_s = core_parts.next().ok_or_else(|| {
            SemVerError::InvalidFormat("missing patch version component".to_owned())
        })?;
        if core_parts.next().is_some() {
            return Err(SemVerError::InvalidFormat(
                "expected exactly three numeric core components".to_owned(),
            ));
        }

        let major = parse_core_u64(major_s)?;
        let minor = parse_core_u64(minor_s)?;
        let patch = parse_core_u64(patch_s)?;

        let pre = match pre_raw {
            None => None,
            Some(raw) => {
                if raw.is_empty() {
                    return Err(SemVerError::InvalidPreRelease(
                        "trailing '-' with empty pre-release".to_owned(),
                    ));
                }
                let mut idents = Vec::new();
                for part in raw.split('.') {
                    if idents.len() >= MAX_PRERELEASE_IDENTS {
                        return Err(SemVerError::InvalidPreRelease(format!(
                            "pre-release exceeds {MAX_PRERELEASE_IDENTS} identifiers"
                        )));
                    }
                    idents.push(PreIdent::parse(part)?);
                }
                Some(idents)
            }
        };

        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }

    /// Returns `true` when this version has pre-release identifiers.
    pub fn is_prerelease(&self) -> bool {
        self.pre.is_some()
    }
}

fn parse_core_u64(raw: &str) -> Result<u64, SemVerError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SemVerError::InvalidFormat(format!(
            "core component '{raw}' must be ASCII digits"
        )));
    }
    if raw.len() > 1 && raw.starts_with('0') {
        return Err(SemVerError::LeadingZero(raw.to_owned()));
    }
    raw.parse::<u64>()
        .map_err(|_| SemVerError::NumericOverflow(raw.to_owned()))
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // SemVer 2.0.0 §11.3: a pre-release version has lower precedence
                // than a normal version.
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (Some(a), Some(b)) => {
                    for (lhs, rhs) in a.iter().zip(b.iter()) {
                        let ord = lhs.cmp(rhs);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    // SemVer 2.0.0 §11.4.4: a larger set of pre-release fields
                    // has higher precedence than a smaller set.
                    a.len().cmp(&b.len())
                }
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(idents) = &self.pre {
            f.write_str("-")?;
            for (idx, ident) in idents.iter().enumerate() {
                if idx > 0 {
                    f.write_str(".")?;
                }
                write!(f, "{ident}")?;
            }
        }
        Ok(())
    }
}

impl FromStr for SemVer {
    type Err = SemVerError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Deterministic machine-readable incompatibility cause for host version gating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncompatibilityReason {
    /// `host_version < min_host_version`.
    HostTooOld,
    /// `host_version >= max_host_version_exclusive`.
    HostTooNew,
    /// `min_host_version >= max_host_version_exclusive` or unparseable SemVer input.
    InvalidRange,
    /// `api_version != "eostage.skill-pack.v1"`.
    ApiVersionMismatch,
}

/// Outcome of evaluating a skill pack's API version and host SemVer window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum HostCompatibility {
    Compatible,
    Incompatible {
        reason: IncompatibilityReason,
        host_version: String,
        min_host_version: String,
        max_host_version_exclusive: String,
    },
}

impl HostCompatibility {
    pub fn is_compatible(&self) -> bool {
        matches!(self, Self::Compatible)
    }

    pub fn incompatibility_reason(&self) -> Option<IncompatibilityReason> {
        match self {
            Self::Compatible => None,
            Self::Incompatible { reason, .. } => Some(*reason),
        }
    }
}

/// Evaluate whether a skill pack targeting `(api_version, [min_host_version, max_host_version_exclusive))`
/// is compatible with the running `host_version`.
///
/// Enforces fail-closed:
/// `api_version == "eostage.skill-pack.v1"` AND
/// `min_host_version < max_host_version_exclusive` AND
/// `min_host_version <= host_version && host_version < max_host_version_exclusive`.
pub fn evaluate_host_compatibility(
    api_version: &str,
    min_host_version: &str,
    max_host_version_exclusive: &str,
    host_version: &str,
) -> HostCompatibility {
    let incompatible = |reason: IncompatibilityReason| HostCompatibility::Incompatible {
        reason,
        host_version: host_version.to_owned(),
        min_host_version: min_host_version.to_owned(),
        max_host_version_exclusive: max_host_version_exclusive.to_owned(),
    };

    if api_version != SKILL_PACK_API_VERSION_V1 {
        return incompatible(IncompatibilityReason::ApiVersionMismatch);
    }

    let (Ok(min_v), Ok(max_v), Ok(host_v)) = (
        SemVer::parse(min_host_version),
        SemVer::parse(max_host_version_exclusive),
        SemVer::parse(host_version),
    ) else {
        return incompatible(IncompatibilityReason::InvalidRange);
    };

    evaluate_host_compatibility_parsed(api_version, &min_v, &max_v, &host_v)
}

/// Evaluate host compatibility using pre-parsed `SemVer` instances.
pub fn evaluate_host_compatibility_parsed(
    api_version: &str,
    min_host_version: &SemVer,
    max_host_version_exclusive: &SemVer,
    host_version: &SemVer,
) -> HostCompatibility {
    let incompatible = |reason: IncompatibilityReason| HostCompatibility::Incompatible {
        reason,
        host_version: host_version.to_string(),
        min_host_version: min_host_version.to_string(),
        max_host_version_exclusive: max_host_version_exclusive.to_string(),
    };

    if api_version != SKILL_PACK_API_VERSION_V1 {
        return incompatible(IncompatibilityReason::ApiVersionMismatch);
    }
    if min_host_version >= max_host_version_exclusive {
        return incompatible(IncompatibilityReason::InvalidRange);
    }
    if host_version < min_host_version {
        return incompatible(IncompatibilityReason::HostTooOld);
    }
    if host_version >= max_host_version_exclusive {
        return incompatible(IncompatibilityReason::HostTooNew);
    }
    HostCompatibility::Compatible
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_semver_and_orders_prerelease_per_spec() {
        // SemVer 2.0.0 §11 canonical ordering chain
        let chain = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "1.1.0",
            "2.0.0-0",
            "2.0.0-1",
            "2.0.0-10",
            "2.0.0-0a",
            "2.0.0-a",
            "2.0.0",
        ];

        let parsed: Vec<SemVer> = chain
            .iter()
            .map(|s| SemVer::parse(s).expect("valid semver"))
            .collect();

        for (raw, v) in chain.iter().zip(&parsed) {
            assert_eq!(v.to_string(), *raw);
        }
        for pair in parsed.windows(2) {
            assert!(pair[0] < pair[1], "expected {} < {}", pair[0], pair[1]);
            assert!(pair[1] > pair[0], "expected {} > {}", pair[1], pair[0]);
        }
        assert!(parsed[0].is_prerelease());
        assert!(!parsed[7].is_prerelease());
    }

    #[test]
    fn rejects_invalid_semver_leading_zeros_and_malformed_prerelease() {
        let invalid = [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            " 1.2.3",
            "1.2.3 ",
            "01.2.3",
            "1.02.3",
            "1.2.03",
            "1.2.3-",
            "1.2.3-01",
            "1.2.3-alpha.01",
            "1.2.3-alpha..1",
            "1.2.3-.alpha",
            "1.2.3-alpha.",
            "1.2.3-alpha_1",
            "1.2.3+build.1",
            "18446744073709551616.0.0",
            "1.0.0-18446744073709551616",
        ];
        for raw in invalid {
            assert!(
                SemVer::parse(raw).is_err(),
                "expected '{raw}' to be rejected"
            );
        }
        // Alphanumeric identifier starting with '0' is valid per SemVer 2.0.0.
        let alpha_with_zero = SemVer::parse("1.2.3-01a").expect("alphanumeric ok");
        assert_eq!(
            alpha_with_zero.pre,
            Some(vec![PreIdent::AlphaNumeric("01a".to_owned())])
        );
    }

    #[test]
    fn gates_host_semver_inclusive_min_exclusive_max() {
        // Exact inclusive lower bound passes.
        assert_eq!(
            evaluate_host_compatibility(SKILL_PACK_API_VERSION_V1, "0.2.0", "0.3.0", "0.2.0"),
            HostCompatibility::Compatible
        );
        // Interior patch and prerelease below exclusive max pass.
        assert_eq!(
            evaluate_host_compatibility(SKILL_PACK_API_VERSION_V1, "0.2.0", "0.3.0", "0.2.5"),
            HostCompatibility::Compatible
        );
        assert_eq!(
            evaluate_host_compatibility(
                SKILL_PACK_API_VERSION_V1,
                "0.2.0",
                "0.3.0",
                "0.3.0-alpha.1"
            ),
            HostCompatibility::Compatible
        );

        // Pre-release of min_host_version is strictly older than min_host_version.
        assert_eq!(
            evaluate_host_compatibility(SKILL_PACK_API_VERSION_V1, "0.2.0", "0.3.0", "0.2.0-rc.1"),
            HostCompatibility::Incompatible {
                reason: IncompatibilityReason::HostTooOld,
                host_version: "0.2.0-rc.1".to_owned(),
                min_host_version: "0.2.0".to_owned(),
                max_host_version_exclusive: "0.3.0".to_owned(),
            }
        );

        // Exact exclusive upper bound is rejected as HostTooNew.
        assert_eq!(
            evaluate_host_compatibility(SKILL_PACK_API_VERSION_V1, "0.2.0", "0.3.0", "0.3.0"),
            HostCompatibility::Incompatible {
                reason: IncompatibilityReason::HostTooNew,
                host_version: "0.3.0".to_owned(),
                min_host_version: "0.2.0".to_owned(),
                max_host_version_exclusive: "0.3.0".to_owned(),
            }
        );

        // Older host version rejected as HostTooOld.
        assert_eq!(
            evaluate_host_compatibility(SKILL_PACK_API_VERSION_V1, "0.2.0", "0.3.0", "0.1.9"),
            HostCompatibility::Incompatible {
                reason: IncompatibilityReason::HostTooOld,
                host_version: "0.1.9".to_owned(),
                min_host_version: "0.2.0".to_owned(),
                max_host_version_exclusive: "0.3.0".to_owned(),
            }
        );

        // Empty or inverted range rejected as InvalidRange.
        assert_eq!(
            evaluate_host_compatibility(SKILL_PACK_API_VERSION_V1, "0.3.0", "0.3.0", "0.3.0"),
            HostCompatibility::Incompatible {
                reason: IncompatibilityReason::InvalidRange,
                host_version: "0.3.0".to_owned(),
                min_host_version: "0.3.0".to_owned(),
                max_host_version_exclusive: "0.3.0".to_owned(),
            }
        );
        assert_eq!(
            evaluate_host_compatibility(SKILL_PACK_API_VERSION_V1, "0.4.0", "0.3.0", "0.3.5"),
            HostCompatibility::Incompatible {
                reason: IncompatibilityReason::InvalidRange,
                host_version: "0.3.5".to_owned(),
                min_host_version: "0.4.0".to_owned(),
                max_host_version_exclusive: "0.3.0".to_owned(),
            }
        );

        // Malformed SemVer fails closed as InvalidRange.
        assert_eq!(
            evaluate_host_compatibility(SKILL_PACK_API_VERSION_V1, "0.02.0", "0.3.0", "0.2.0"),
            HostCompatibility::Incompatible {
                reason: IncompatibilityReason::InvalidRange,
                host_version: "0.2.0".to_owned(),
                min_host_version: "0.02.0".to_owned(),
                max_host_version_exclusive: "0.3.0".to_owned(),
            }
        );

        // API version drift fails closed as ApiVersionMismatch.
        assert_eq!(
            evaluate_host_compatibility("eostage.skill-pack.v2", "0.2.0", "0.3.0", "0.2.0"),
            HostCompatibility::Incompatible {
                reason: IncompatibilityReason::ApiVersionMismatch,
                host_version: "0.2.0".to_owned(),
                min_host_version: "0.2.0".to_owned(),
                max_host_version_exclusive: "0.3.0".to_owned(),
            }
        );
    }
}
