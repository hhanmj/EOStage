//! Data models for the EGMS Archive API and CLMS service key credentials.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::{Zeroize, Zeroizing};

use crate::declarative_catalog::spatial::{AoiPolygon, Bbox};

use super::auth::{validate_rsa_private_key_pem, validate_token_uri};
use super::client::validate_safe_token;
use super::{EgmsError, EGMS_ATTRIBUTION};

/// EGMS product level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum EgmsLevel {
    #[serde(rename = "L2a", alias = "L2A", alias = "l2a")]
    L2a,
    #[serde(rename = "L2b", alias = "L2B", alias = "l2b")]
    L2b,
    #[serde(rename = "L3", alias = "l3")]
    L3,
}

impl EgmsLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::L2a => "L2a",
            Self::L2b => "L2b",
            Self::L3 => "L3",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::L2a => "Basic (L2a)",
            Self::L2b => "Calibrated (L2b)",
            Self::L3 => "Ortho (L3)",
        }
    }

    pub fn spatial_unit(self) -> &'static str {
        match self {
            Self::L2a | Self::L2b => "burst",
            Self::L3 => "100km_tile",
        }
    }
}

impl fmt::Display for EgmsLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// EGMS release generation.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[allow(non_camel_case_types)]
pub enum EgmsRelease {
    #[default]
    #[serde(rename = "2020-2025", alias = "2020_2025")]
    R2020_2025,
    #[serde(rename = "2020-2024", alias = "2020_2024")]
    R2020_2024,
    #[serde(rename = "2019-2023", alias = "2019_2023")]
    R2019_2023,
    #[serde(rename = "2018-2022", alias = "2018_2022")]
    R2018_2022,
    #[serde(rename = "2015-2021", alias = "2015_2021")]
    R2015_2021,
}

impl EgmsRelease {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::R2020_2025 => "2020-2025",
            Self::R2020_2024 => "2020-2024",
            Self::R2019_2023 => "2019-2023",
            Self::R2018_2022 => "2018-2022",
            Self::R2015_2021 => "2015-2021",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::R2020_2025 | Self::R2020_2024)
    }

    pub fn is_archived(self) -> bool {
        !self.is_active()
    }

    pub fn supports_community_mirror(self) -> bool {
        matches!(self, Self::R2019_2023)
    }
}

impl fmt::Display for EgmsRelease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Sentinel-1 pass direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EgmsDirection {
    #[serde(rename = "Ascending")]
    Ascending,
    #[serde(rename = "Descending")]
    Descending,
}

impl EgmsDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ascending => "Ascending",
            Self::Descending => "Descending",
        }
    }
}

impl fmt::Display for EgmsDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Sentinel-1 IW sub-swath identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EgmsSwath {
    #[serde(rename = "IW1")]
    Iw1,
    #[serde(rename = "IW2")]
    Iw2,
    #[serde(rename = "IW3")]
    Iw3,
}

impl EgmsSwath {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Iw1 => "IW1",
            Self::Iw2 => "IW2",
            Self::Iw3 => "IW3",
        }
    }
}

impl fmt::Display for EgmsSwath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Decomposed displacement component for L3 Ortho products.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EgmsOrthoComponent {
    #[serde(rename = "U")]
    Vertical,
    #[serde(rename = "E")]
    EastWest,
}

impl EgmsOrthoComponent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vertical => "U",
            Self::EastWest => "E",
        }
    }
}

impl fmt::Display for EgmsOrthoComponent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Deserialize)]
#[serde(transparent)]
struct ZeroizingString(String);

impl Drop for ZeroizingString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Deserialize)]
struct RawClmsServiceKey {
    client_id: String,
    user_id: String,
    token_uri: String,
    private_key: ZeroizingString,
}

/// Parsed CLMS API 2.0 `token.jwt` service key.
///
/// The RSA private key PEM is held exclusively in a `Zeroizing<String>` and is
/// unconditionally redacted in `Debug` and `Display`.
pub struct ClmsServiceKey {
    client_id: String,
    user_id: String,
    token_uri: String,
    private_key: Zeroizing<String>,
}

impl Clone for ClmsServiceKey {
    fn clone(&self) -> Self {
        Self {
            client_id: self.client_id.clone(),
            user_id: self.user_id.clone(),
            token_uri: self.token_uri.clone(),
            private_key: Zeroizing::new((*self.private_key).clone()),
        }
    }
}

impl fmt::Debug for ClmsServiceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClmsServiceKey")
            .field("client_id", &self.client_id)
            .field("user_id", &self.user_id)
            .field("token_uri", &self.token_uri)
            .field("private_key", &"[REDACTED]")
            .finish()
    }
}

impl fmt::Display for ClmsServiceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ClmsServiceKey(client_id={}, user_id={}, token_uri={}, private_key=[REDACTED])",
            self.client_id, self.user_id, self.token_uri
        )
    }
}

impl ClmsServiceKey {
    /// Parses and validates a CLMS `token.jwt` JSON document.
    pub fn from_json(raw_json: &str) -> Result<Self, EgmsError> {
        Self::from_json_with_options(raw_json, false)
    }

    /// Parses and validates a CLMS `token.jwt` JSON document, optionally
    /// allowing loopback HTTP `token_uri` strictly for offline unit tests.
    pub fn from_json_with_options(
        raw_json: &str,
        allow_loopback_http: bool,
    ) -> Result<Self, EgmsError> {
        let mut raw_buf = Zeroizing::new(raw_json.to_owned());
        let mut parsed: RawClmsServiceKey = serde_json::from_str(&raw_buf)
            .map_err(|_| EgmsError::InvalidCredential("malformed CLMS service key JSON".into()))?;
        raw_buf.clear();

        let client_id = validate_non_empty_id(&parsed.client_id, "client_id")?;
        let user_id = validate_non_empty_id(&parsed.user_id, "user_id")?;
        let token_uri = validate_token_uri(&parsed.token_uri, allow_loopback_http)?
            .as_str()
            .to_owned();
        let private_key = Zeroizing::new(std::mem::take(&mut parsed.private_key.0));
        if private_key.trim().is_empty() {
            return Err(EgmsError::InvalidCredential(
                "private_key must not be empty".into(),
            ));
        }
        validate_rsa_private_key_pem(private_key.as_str())?;

        Ok(Self {
            client_id,
            user_id,
            token_uri,
            private_key,
        })
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn token_uri(&self) -> &str {
        &self.token_uri
    }

    pub(crate) fn private_key_pem(&self) -> &str {
        self.private_key.as_str()
    }
}

fn validate_non_empty_id(raw: &str, field: &str) -> Result<String, EgmsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EgmsError::InvalidCredential(format!(
            "{field} must not be empty"
        )));
    }
    if trimmed.len() > 256 {
        return Err(EgmsError::InvalidCredential(format!(
            "{field} exceeds maximum length of 256 characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(EgmsError::InvalidCredential(format!(
            "{field} must not contain control characters"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Request parameters for searching the EGMS Archive API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EgmsSearchRequest {
    pub aoi: AoiPolygon,
    pub levels: Vec<EgmsLevel>,
    pub releases: Vec<EgmsRelease>,
    #[serde(default)]
    pub directions: Vec<EgmsDirection>,
    #[serde(default)]
    pub swaths: Vec<EgmsSwath>,
    #[serde(default)]
    pub ortho_components: Vec<EgmsOrthoComponent>,
    #[serde(default)]
    pub relative_orbits: Vec<u16>,
    #[serde(default)]
    pub burst_cycles: Vec<String>,
    #[serde(default = "default_strict_local_intersection")]
    pub strict_local_intersection: bool,
    #[serde(default)]
    pub limit: Option<usize>,
}

fn default_strict_local_intersection() -> bool {
    true
}

impl EgmsSearchRequest {
    /// Builds a search request using the default active release (`2020-2025`).
    pub fn with_default_release(aoi: AoiPolygon, levels: Vec<EgmsLevel>) -> Self {
        Self {
            aoi,
            levels,
            releases: vec![EgmsRelease::default()],
            directions: Vec::new(),
            swaths: Vec::new(),
            ortho_components: Vec::new(),
            relative_orbits: Vec::new(),
            burst_cycles: Vec::new(),
            strict_local_intersection: true,
            limit: None,
        }
    }

    pub fn validate(&self) -> Result<(), EgmsError> {
        self.aoi
            .validate()
            .map_err(EgmsError::from_catalog_security)?;
        if self.levels.is_empty() {
            return Err(EgmsError::InvalidQuery(
                "at least one EGMS level filter (L2a, L2b, or L3) is required".into(),
            ));
        }
        if self.releases.is_empty() {
            return Err(EgmsError::InvalidQuery(
                "at least one EGMS release filter (for example 2020-2025) is required".into(),
            ));
        }
        if let Some(orbit) = self.relative_orbits.iter().copied().find(|&o| o == 0) {
            return Err(EgmsError::InvalidQuery(format!(
                "invalid relative_orbit value {orbit}; must be >= 1"
            )));
        }
        for cycle in &self.burst_cycles {
            validate_safe_token(cycle, "burst_cycles")?;
        }
        if self.limit == Some(0) {
            return Err(EgmsError::InvalidQuery(
                "limit must be at least 1 when specified".into(),
            ));
        }
        Ok(())
    }
}

/// A single matching EGMS burst (`L2a`/`L2b`) or 100 km tile (`L3`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EgmsTileHit {
    pub id: String,
    pub level: EgmsLevel,
    pub release: EgmsRelease,
    #[serde(default)]
    pub direction: Option<EgmsDirection>,
    #[serde(default)]
    pub swath: Option<EgmsSwath>,
    #[serde(default)]
    pub ortho_component: Option<EgmsOrthoComponent>,
    #[serde(default)]
    pub relative_orbit: Option<u16>,
    #[serde(default)]
    pub burst_id: Option<String>,
    #[serde(default)]
    pub tile_code: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub epsg: Option<u32>,
    #[serde(default)]
    pub query_id: Option<String>,
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub bbox: Option<Bbox>,
    #[serde(default)]
    pub geometry: Option<Value>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    pub intersects_aoi: bool,
    pub overlap_ratio: f64,
    #[serde(default = "default_attribution")]
    pub provenance: String,
}

fn default_attribution() -> String {
    EGMS_ATTRIBUTION.to_owned()
}

/// Aggregated search response across one or more subdivided bbox tiles.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EgmsSearchResponse {
    pub query_ids: Vec<String>,
    pub tiles: Vec<EgmsTileHit>,
    pub remote_bboxes_queried: Vec<Bbox>,
    pub filtered_out_count: usize,
    pub provenance: String,
    pub attribution: String,
}

/// Discovered metadata options returned by `/insar-api/archive`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EgmsArchiveMetadata {
    pub levels: Vec<String>,
    pub releases: Vec<String>,
    pub swaths: Vec<String>,
    pub burst_cycles: Vec<String>,
    pub relative_orbits: Vec<u16>,
    pub directions: Vec<String>,
    pub raw: Value,
}
