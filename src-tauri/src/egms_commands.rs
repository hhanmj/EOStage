//! Standalone Tauri IPC module for Copernicus CLMS EGMS credentials, spatial
//! tile search, and confined ZIP download with attribution sidecar output.
//!
//! Strictly decoupled from `geodata_tools.rs`. Presence-only credential
//! endpoints never echo service key JSON, client/user IDs, PEM data, or bearer
//! tokens.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use insar_agent::session::StoreAccess;
use insar_core::ProxyPolicy;
use insar_download::{
    clear_desktop_clms_egms, desktop_clms_egms_status, store_desktop_clms_egms_service_key,
    with_desktop_clms_egms_service_key, CLMS_EGMS_KEYRING_SERVICE,
};
use insar_provider::declarative_catalog::spatial::AoiPolygon;
use insar_provider::egms::{
    plan_egms_query_bboxes, resolve_archive_download_url, validate_bbox, validate_safe_token,
    ClmsServiceKey, CommunityMirrorClient, CommunityMirrorConfig, EgmsClient, EgmsClientConfig,
    EgmsDirection, EgmsError, EgmsLevel, EgmsOrthoComponent, EgmsRelease, EgmsSearchRequest,
    EgmsSwath, EgmsTileHit, COMMUNITY_MIRROR_PROVENANCE, DEFAULT_MAX_DOWNLOAD_BYTES,
    EGMS_ATTRIBUTION, OFFICIAL_EGMS_PROVENANCE,
};
use insar_provider::open_science::parse_aoi_geojson;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tauri::{Manager, State, WebviewWindow};
use zeroize::Zeroizing;
use zip::ZipArchive;

use crate::agent::AgentHostState;
use crate::application::ApplicationServiceState;
use crate::commands::validate_application_window;
use crate::error::ShellError;

const MAX_FILENAME_BYTES: usize = 180;
const MAX_COLLISION_ATTEMPTS: u32 = 10_000;
pub(crate) const MAX_EGMS_ZIP_ENTRIES: usize = 64;
pub(crate) const MAX_EGMS_ZIP_UNCOMPRESSED_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB
pub(crate) const MAX_EGMS_ZIP_COMPRESSION_RATIO: u64 = 100;
const MIN_RATIO_CHECK_UNCOMPRESSED_BYTES: u64 = 1024 * 1024; // 1 MiB
const ZIP_VERIFY_CHUNK_BYTES: usize = 64 * 1024;
const EGMS_SIDECAR_SUFFIX: &str = ".meta.json";
const REDACTED_MARKER: &str = "[redacted]";

static PARTIAL_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgmsCredentialStatusResponse {
    /// Presence-only state: `"set"`, `"none"`, or `"unavailable"`.
    pub status: String,
    pub configured: bool,
    pub keyring_service: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EgmsSearchTilesRequest {
    #[serde(default)]
    pub bbox: Option<[f64; 4]>,
    #[serde(default)]
    pub aoi_geojson: Option<Value>,
    #[serde(default)]
    pub level: Option<EgmsLevel>,
    #[serde(default)]
    pub levels: Vec<EgmsLevel>,
    #[serde(default)]
    pub release: Option<EgmsRelease>,
    #[serde(default)]
    pub direction: Option<EgmsDirection>,
    #[serde(default)]
    pub directions: Vec<EgmsDirection>,
    #[serde(default)]
    pub swath: Option<EgmsSwath>,
    #[serde(default)]
    pub swaths: Vec<EgmsSwath>,
    #[serde(default)]
    pub ortho_component: Option<EgmsOrthoComponent>,
    #[serde(default)]
    pub ortho_components: Vec<EgmsOrthoComponent>,
    #[serde(default)]
    pub relative_orbits: Vec<u16>,
    #[serde(default)]
    pub burst_cycles: Vec<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub include_community_preview: bool,
    #[serde(default)]
    pub community_country_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgmsCommunityPreviewHint {
    pub provenance: String,
    pub attribution: String,
    pub release: String,
    pub level: String,
    pub country_code: Option<String>,
    pub pmtiles_hint_url: Option<String>,
    pub notice: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EgmsSearchTilesResponse {
    pub ok: bool,
    pub credential_status: String,
    pub query_ids: Vec<String>,
    pub tile_count: usize,
    pub tiles: Vec<EgmsTileHit>,
    pub remote_bboxes_queried: Vec<[f64; 4]>,
    pub filtered_out_count: usize,
    pub release: String,
    pub provenance: String,
    pub attribution: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub community_preview_hints: Vec<EgmsCommunityPreviewHint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgmsDownloadTileRequest {
    /// Explicit EGMS download URL. May be omitted (or `"[redacted]"`) when
    /// `query_id` and `filename` are provided, in which case the canonical URL
    /// is rebuilt deterministically against the configured archive base URL.
    #[serde(default)]
    pub download_url: Option<String>,
    pub filename: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub tile_id: Option<String>,
    #[serde(default)]
    pub level: Option<EgmsLevel>,
    #[serde(default)]
    pub release: Option<EgmsRelease>,
    #[serde(default)]
    pub query_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgmsDownloadTileResult {
    pub workspace_id: String,
    pub saved_path: String,
    pub relative_path: String,
    pub sidecar_path: String,
    pub sidecar_relative_path: String,
    pub filename: String,
    pub bytes_written: u64,
    pub sha256: String,
    pub zip_entries: usize,
    pub zip_uncompressed_bytes: u64,
    pub provenance: String,
    pub attribution: String,
    pub retrieved_at_utc: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ValidatedZipSummary {
    pub(crate) entry_count: usize,
    pub(crate) total_uncompressed_bytes: u64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ZipLimits {
    pub(crate) max_entries: usize,
    pub(crate) max_uncompressed_bytes: u64,
    pub(crate) max_compression_ratio: u64,
}

impl Default for ZipLimits {
    fn default() -> Self {
        Self {
            max_entries: MAX_EGMS_ZIP_ENTRIES,
            max_uncompressed_bytes: MAX_EGMS_ZIP_UNCOMPRESSED_BYTES,
            max_compression_ratio: MAX_EGMS_ZIP_COMPRESSION_RATIO,
        }
    }
}

/// RAII cleanup guard for staging files strictly created and owned by the current call.
/// Verifies file identity (regular non-symlink file, matching `(dev, ino)` on Unix)
/// before deleting on drop.
struct StagingFileGuard {
    path: Option<PathBuf>,
    #[cfg(unix)]
    identity: Option<(u64, u64)>,
}

impl StagingFileGuard {
    fn new(path: PathBuf, file: &fs::File) -> Self {
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            file.metadata().ok().map(|m| (m.dev(), m.ino()))
        };
        #[cfg(not(unix))]
        let _ = file;
        Self {
            path: Some(path),
            #[cfg(unix)]
            identity,
        }
    }

    fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

impl Drop for StagingFileGuard {
    fn drop(&mut self) {
        let Some(ref p) = self.path else {
            return;
        };
        let Ok(meta) = fs::symlink_metadata(p) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let Some((dev, ino)) = self.identity {
                if meta.dev() != dev || meta.ino() != ino {
                    return;
                }
            } else {
                return;
            }
        }
        let _ = fs::remove_file(p);
    }
}

fn open_create_new_nofollow(path: &Path) -> io::Result<fs::File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

fn egms_err(code: &'static str, key: &'static str, detail: impl Into<String>) -> ShellError {
    let mut err = ShellError::with_code(code, key);
    err.context = Some(detail.into());
    err
}

fn map_egms_error(err: EgmsError) -> ShellError {
    let (code, key) = match &err {
        EgmsError::InvalidCredential(_) | EgmsError::AuthSigning(_) => {
            ("EGMS_CREDENTIAL_INVALID", "egms.credential_invalid")
        }
        EgmsError::TokenExchange { .. } => ("EGMS_AUTH_FAILED", "egms.auth_failed"),
        EgmsError::InvalidQuery(_) | EgmsError::TileBudgetExceeded { .. } => {
            ("EGMS_INVALID_REQUEST", "egms.invalid_request")
        }
        EgmsError::SecurityViolation(_) | EgmsError::MirrorDisabled => {
            ("EGMS_BLOCKED_URL", "egms.blocked_url")
        }
        EgmsError::ResponseTooLarge { .. } => ("EGMS_FILE_TOO_LARGE", "egms.file_too_large"),
        EgmsError::HttpStatus { .. } | EgmsError::DecodeError(_) | EgmsError::Catalog(_) => {
            ("EGMS_UPSTREAM_ERROR", "egms.upstream_error")
        }
    };
    egms_err(code, key, err.to_string())
}

fn build_credential_status(status: String) -> EgmsCredentialStatusResponse {
    let normalized = match status.as_str() {
        "set" => "set".to_owned(),
        "none" => "none".to_owned(),
        _ => "unavailable".to_owned(),
    };
    EgmsCredentialStatusResponse {
        configured: normalized == "set",
        status: normalized,
        keyring_service: CLMS_EGMS_KEYRING_SERVICE.to_owned(),
    }
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(crate) fn sanitize_egms_zip_filename(raw: &str) -> Result<String, ShellError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(|c| c.is_control() || c == '\0')
    {
        return Err(egms_err(
            "EGMS_INVALID_FILENAME",
            "egms.invalid_request",
            format!("unsafe or invalid EGMS filename: '{raw}'"),
        ));
    }
    let cleaned = trimmed.trim_end_matches(['.', ' ']).trim();
    if cleaned.is_empty()
        || cleaned == "."
        || cleaned == ".."
        || cleaned.len() > MAX_FILENAME_BYTES
        || is_windows_reserved_device_name(cleaned)
        || !cleaned.to_ascii_lowercase().ends_with(".zip")
    {
        return Err(egms_err(
            "EGMS_INVALID_FILENAME",
            "egms.invalid_request",
            format!("EGMS download filename must be a safe .zip filename: '{raw}'"),
        ));
    }
    Ok(cleaned.to_owned())
}

fn validate_optional_token(raw: Option<&str>, field: &str) -> Result<Option<String>, ShellError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(value) => validate_safe_token(value, field)
            .map(Some)
            .map_err(map_egms_error),
        None => Ok(None),
    }
}

pub(crate) fn is_redacted_or_empty_url(raw: Option<&str>) -> bool {
    match raw.map(str::trim) {
        None | Some("") => true,
        Some(s) => s.eq_ignore_ascii_case(REDACTED_MARKER),
    }
}

fn validate_explicit_download_url(base_url: &Url, raw_url: &str) -> Result<Url, ShellError> {
    let trimmed = raw_url.trim();
    let parsed = Url::parse(trimmed).map_err(|err| {
        egms_err(
            "EGMS_BLOCKED_URL",
            "egms.blocked_url",
            format!("malformed download URL: {err}"),
        )
    })?;
    let base_path = base_url.path().trim_end_matches('/');
    let required_prefix = format!("{base_path}/download/");
    if parsed.origin() != base_url.origin()
        || !parsed.path().starts_with(&required_prefix)
        || parsed.path().len() == required_prefix.len()
        || parsed.path().contains("..")
        || parsed.path().contains('\\')
        || parsed.path().contains('%')
        || parsed.fragment().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(egms_err(
            "EGMS_BLOCKED_URL",
            "egms.blocked_url",
            "download URL must match EGMS Archive API origin and /download/ prefix",
        ));
    }
    Ok(parsed)
}

/// Resolves the canonical EGMS Archive API download URL.
///
/// - When `explicit_url` is omitted, empty, or `"[redacted]"` (produced by
///   `sanitize_for_agent_trace`), deterministically builds the URL from
///   `(base_url, query_id, clean_filename)`.
/// - When `explicit_url` is provided, strictly validates its origin and
///   `/download/` prefix first. If `safe_value` stripped `?id=<query_id>` from
///   that validated URL, rebuilds the canonical URL using `query_id`.
pub(crate) fn resolve_egms_download_url(
    base_url: &Url,
    explicit_url: Option<&str>,
    query_id: Option<&str>,
    clean_filename: &str,
) -> Result<String, ShellError> {
    if is_redacted_or_empty_url(explicit_url) {
        let qid = query_id.ok_or_else(|| {
            egms_err(
                "EGMS_INVALID_REQUEST",
                "egms.invalid_request",
                "download_url was omitted or redacted; query_id is required alongside filename",
            )
        })?;
        return resolve_archive_download_url(base_url, qid, clean_filename)
            .map(|u| u.to_string())
            .map_err(map_egms_error);
    }

    let raw_url = explicit_url.unwrap_or_default();
    let parsed = validate_explicit_download_url(base_url, raw_url)?;
    let has_id_param = parsed
        .query_pairs()
        .any(|(k, v)| k == "id" && !v.trim().is_empty());
    if has_id_param {
        return Ok(parsed.to_string());
    }

    if let Some(qid) = query_id {
        return resolve_archive_download_url(base_url, qid, clean_filename)
            .map(|u| u.to_string())
            .map_err(map_egms_error);
    }

    Err(egms_err(
        "EGMS_INVALID_REQUEST",
        "egms.invalid_request",
        "download_url is missing query parameter `id` and no query_id was provided",
    ))
}

fn canonical_url_without_query(raw_url: &str) -> String {
    match Url::parse(raw_url) {
        Ok(mut u) => {
            u.set_query(None);
            u.set_fragment(None);
            u.to_string()
        }
        Err(_) => String::new(),
    }
}

fn bbox_to_aoi_polygon(bbox: [f64; 4]) -> Result<AoiPolygon, ShellError> {
    let [west, south, east, north] = validate_bbox(bbox).map_err(map_egms_error)?;
    if east <= west || north <= south {
        return Err(egms_err(
            "EGMS_INVALID_REQUEST",
            "egms.invalid_request",
            "bbox must satisfy west < east and south < north",
        ));
    }
    Ok(AoiPolygon {
        exterior: vec![
            [west, south],
            [east, south],
            [east, north],
            [west, north],
            [west, south],
        ],
        holes: Vec::new(),
    })
}

/// Parses ALL polygon components and interior holes from GeoJSON `Polygon`,
/// `MultiPolygon`, `Feature`, or `FeatureCollection`, or converts a WGS84 `bbox`.
pub(crate) fn parse_egms_aoi_polygons(
    bbox: Option<[f64; 4]>,
    aoi_geojson: Option<&Value>,
) -> Result<Vec<AoiPolygon>, ShellError> {
    if let Some(geo) = aoi_geojson.filter(|v| !v.is_null()) {
        let polygons = parse_aoi_geojson(geo).map_err(|err| {
            egms_err(
                "EGMS_INVALID_REQUEST",
                "egms.invalid_request",
                err.to_string(),
            )
        })?;
        for poly in &polygons {
            poly.validate().map_err(|err| {
                egms_err(
                    "EGMS_INVALID_REQUEST",
                    "egms.invalid_request",
                    err.to_string(),
                )
            })?;
        }
        return Ok(polygons);
    }
    if let Some(b) = bbox {
        return Ok(vec![bbox_to_aoi_polygon(b)?]);
    }
    Err(egms_err(
        "EGMS_INVALID_REQUEST",
        "egms.invalid_request",
        "EGMS search requires either `bbox` or `aoi_geojson`",
    ))
}

pub(crate) fn build_egms_search_requests(
    req: &EgmsSearchTilesRequest,
) -> Result<(Vec<EgmsSearchRequest>, EgmsRelease), ShellError> {
    if req.limit == Some(0) {
        return Err(egms_err(
            "EGMS_INVALID_REQUEST",
            "egms.invalid_request",
            "limit must be at least 1 when specified",
        ));
    }
    let polygons = parse_egms_aoi_polygons(req.bbox, req.aoi_geojson.as_ref())?;
    let mut levels = req.levels.clone();
    if let Some(lvl) = req.level {
        if !levels.contains(&lvl) {
            levels.push(lvl);
        }
    }
    if levels.is_empty() {
        return Err(egms_err(
            "EGMS_INVALID_REQUEST",
            "egms.invalid_request",
            "at least one EGMS level (`L2a`, `L2b`, or `L3`) is required",
        ));
    }
    let release = req.release.unwrap_or(EgmsRelease::R2020_2025);
    let mut directions = req.directions.clone();
    if let Some(dir) = req.direction {
        if !directions.contains(&dir) {
            directions.push(dir);
        }
    }
    let mut swaths = req.swaths.clone();
    if let Some(sw) = req.swath {
        if !swaths.contains(&sw) {
            swaths.push(sw);
        }
    }
    let mut ortho_components = req.ortho_components.clone();
    if let Some(comp) = req.ortho_component {
        if !ortho_components.contains(&comp) {
            ortho_components.push(comp);
        }
    }

    let mut requests = Vec::with_capacity(polygons.len());
    for aoi in polygons {
        let search_req = EgmsSearchRequest {
            aoi,
            levels: levels.clone(),
            releases: vec![release],
            directions: directions.clone(),
            swaths: swaths.clone(),
            ortho_components: ortho_components.clone(),
            relative_orbits: req.relative_orbits.clone(),
            burst_cycles: req.burst_cycles.clone(),
            strict_local_intersection: true,
            limit: None,
        };
        search_req.validate().map_err(map_egms_error)?;
        requests.push(search_req);
    }
    Ok((requests, release))
}

pub(crate) fn build_community_preview_hints(
    country_code: Option<&str>,
    proxy_policy: ProxyPolicy,
) -> Vec<EgmsCommunityPreviewHint> {
    let mirror_cfg = CommunityMirrorConfig {
        enabled: true,
        proxy_policy,
        ..CommunityMirrorConfig::default()
    };
    let clean_cc = country_code
        .map(str::trim)
        .filter(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(str::to_ascii_uppercase);
    let pmtiles_hint_url = CommunityMirrorClient::new(mirror_cfg)
        .ok()
        .and_then(|client| client.build_pmtiles_url("EGMS_L2a_2019_2023.pmtiles").ok())
        .map(|u| u.to_string());
    vec![EgmsCommunityPreviewHint {
        provenance: COMMUNITY_MIRROR_PROVENANCE.to_owned(),
        attribution: EGMS_ATTRIBUTION.to_owned(),
        release: EgmsRelease::R2019_2023.as_str().to_owned(),
        level: EgmsLevel::L2a.as_str().to_owned(),
        country_code: clean_cc,
        pmtiles_hint_url,
        notice: "Opt-in zero-auth community preview mirror (2019-2023, L2a). Never receives CLMS credentials.".to_owned(),
    }]
}

fn load_service_key_for_execution(allow_loopback_http: bool) -> Result<ClmsServiceKey, ShellError> {
    let parsed = with_desktop_clms_egms_service_key(|raw_json| {
        ClmsServiceKey::from_json_with_options(raw_json, allow_loopback_http)
    })
    .map_err(|_| {
        egms_err(
            "EGMS_CREDENTIAL_UNAVAILABLE",
            "egms.credential_unavailable",
            "unable to access CLMS EGMS credential store",
        )
    })?;
    match parsed {
        Some(Ok(key)) => Ok(key),
        Some(Err(err)) => Err(map_egms_error(err)),
        None => Err(egms_err(
            "EGMS_CREDENTIAL_REQUIRED",
            "egms.credential_required",
            "CLMS EGMS service key is not configured; save token.jwt JSON in Settings or opt in to community preview",
        )),
    }
}

pub(crate) fn search_egms_tiles_core(
    request: &EgmsSearchTilesRequest,
    proxy_policy: ProxyPolicy,
    config: Option<EgmsClientConfig>,
    explicit_key: Option<&ClmsServiceKey>,
) -> Result<EgmsSearchTilesResponse, ShellError> {
    search_egms_tiles_core_with_status_override(request, proxy_policy, config, explicit_key, None)
}

pub(crate) fn search_egms_tiles_core_with_status_override(
    request: &EgmsSearchTilesRequest,
    proxy_policy: ProxyPolicy,
    config: Option<EgmsClientConfig>,
    explicit_key: Option<&ClmsServiceKey>,
    cred_status_override: Option<&str>,
) -> Result<EgmsSearchTilesResponse, ShellError> {
    let (search_reqs, release) = build_egms_search_requests(request)?;
    let cfg = config.unwrap_or_else(|| EgmsClientConfig {
        proxy_policy,
        allow_community_preview_mirror: request.include_community_preview,
        ..EgmsClientConfig::default()
    });
    let community_preview_hints = if request.include_community_preview {
        build_community_preview_hints(request.community_country_code.as_deref(), proxy_policy)
    } else {
        Vec::new()
    };

    let cred_status = if explicit_key.is_some() {
        "set".to_owned()
    } else if let Some(status) = cred_status_override {
        status.to_owned()
    } else {
        desktop_clms_egms_status()
    };

    if explicit_key.is_none() && cred_status != "set" {
        if request.include_community_preview {
            return Ok(EgmsSearchTilesResponse {
                ok: true,
                credential_status: cred_status,
                query_ids: Vec::new(),
                tile_count: 0,
                tiles: Vec::new(),
                remote_bboxes_queried: Vec::new(),
                filtered_out_count: 0,
                release: release.as_str().to_owned(),
                provenance: COMMUNITY_MIRROR_PROVENANCE.to_owned(),
                attribution: EGMS_ATTRIBUTION.to_owned(),
                community_preview_hints,
            });
        }
        return Err(egms_err(
            "EGMS_CREDENTIAL_REQUIRED",
            "egms.credential_required",
            "CLMS EGMS service key is not configured; save token.jwt JSON in Settings or enable include_community_preview",
        ));
    }

    // Enforce shared max_query_tiles budget across ALL polygon components
    // before issuing any remote request.
    let mut total_planned_tiles = 0usize;
    for sr in &search_reqs {
        let planned =
            plan_egms_query_bboxes(&sr.aoi, cfg.max_query_tiles).map_err(map_egms_error)?;
        total_planned_tiles = total_planned_tiles.saturating_add(planned.len());
        if total_planned_tiles > cfg.max_query_tiles {
            return Err(map_egms_error(EgmsError::TileBudgetExceeded {
                required_tiles: total_planned_tiles,
                max_tiles: cfg.max_query_tiles,
            }));
        }
    }

    let client = EgmsClient::new(cfg).map_err(map_egms_error)?;
    let loaded_key;
    let key_ref = match explicit_key {
        Some(key) => key,
        None => {
            loaded_key = load_service_key_for_execution(client.config().allow_loopback_http)?;
            &loaded_key
        }
    };

    let mut query_ids = Vec::new();
    let mut seen_query_ids = HashSet::new();
    let mut remote_bboxes = Vec::new();
    let mut seen_bboxes = HashSet::new();
    let mut tile_map: HashMap<(String, EgmsLevel, EgmsRelease), EgmsTileHit> = HashMap::new();
    let mut filtered_out_count = 0usize;
    let mut provenance = OFFICIAL_EGMS_PROVENANCE.to_owned();
    let mut attribution = EGMS_ATTRIBUTION.to_owned();

    for sr in &search_reqs {
        let resp = client.search(key_ref, sr).map_err(map_egms_error)?;
        provenance = resp.provenance;
        attribution = resp.attribution;
        filtered_out_count = filtered_out_count.saturating_add(resp.filtered_out_count);
        for qid in resp.query_ids {
            if seen_query_ids.insert(qid.clone()) {
                query_ids.push(qid);
            }
        }
        for bbox in resp.remote_bboxes_queried {
            let key = bbox.map(f64::to_bits);
            if seen_bboxes.insert(key) {
                remote_bboxes.push(bbox);
            }
        }
        for hit in resp.tiles {
            let dedup_key = (hit.id.clone(), hit.level, hit.release);
            match tile_map.get(&dedup_key) {
                Some(existing) if existing.overlap_ratio >= hit.overlap_ratio => {}
                _ => {
                    tile_map.insert(dedup_key, hit);
                }
            }
        }
    }

    let mut tiles: Vec<EgmsTileHit> = tile_map.into_values().collect();
    tiles.sort_by(|a, b| {
        b.overlap_ratio
            .total_cmp(&a.overlap_ratio)
            .then_with(|| a.id.cmp(&b.id))
    });
    if let Some(limit) = request.limit {
        tiles.truncate(limit);
    }

    let tile_count = tiles.len();
    Ok(EgmsSearchTilesResponse {
        ok: true,
        credential_status: cred_status,
        query_ids,
        tile_count,
        tiles,
        remote_bboxes_queried: remote_bboxes,
        filtered_out_count,
        release: release.as_str().to_owned(),
        provenance,
        attribution,
        community_preview_hints,
    })
}

fn validate_zip_entry_path(raw_name: &str) -> Result<(), ShellError> {
    if raw_name.is_empty()
        || raw_name.starts_with('/')
        || raw_name.starts_with('\\')
        || raw_name.contains('\\')
        || raw_name.contains(':')
        || raw_name.contains("..")
        || raw_name.chars().any(|c| c.is_control() || c == '\0')
    {
        return Err(egms_err(
            "EGMS_UNSAFE_ZIP_ENTRY",
            "egms.invalid_archive",
            format!("ZIP entry path rejected: '{raw_name}'"),
        ));
    }
    for component in Path::new(raw_name).components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(egms_err(
                    "EGMS_UNSAFE_ZIP_ENTRY",
                    "egms.invalid_archive",
                    format!("ZIP entry path escapes extraction root: '{raw_name}'"),
                ));
            }
        }
    }
    Ok(())
}

/// Overflow-safe exact compression-ratio check (`uncompressed / compressed > max_ratio`).
/// Rejects `compressed == 0 && uncompressed > 0` and avoids integer-division truncation.
fn exceeds_compression_ratio(uncompressed: u64, compressed: u64, max_ratio: u64) -> bool {
    if uncompressed < MIN_RATIO_CHECK_UNCOMPRESSED_BYTES {
        return false;
    }
    if compressed == 0 {
        return true;
    }
    u128::from(uncompressed) > u128::from(compressed).saturating_mul(u128::from(max_ratio))
}

/// Strictly validates a downloaded EGMS ZIP archive against corruption, path
/// traversal, symlinks, encrypted entries, and zip-bomb expansion limits.
pub(crate) fn validate_egms_zip_bytes(
    bytes: &[u8],
    limits: ZipLimits,
) -> Result<ValidatedZipSummary, ShellError> {
    if bytes.is_empty() {
        return Err(egms_err(
            "EGMS_INVALID_ARCHIVE",
            "egms.invalid_archive",
            "downloaded EGMS archive is empty",
        ));
    }
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|err| {
        egms_err(
            "EGMS_INVALID_ARCHIVE",
            "egms.invalid_archive",
            format!("downloaded payload is not a valid ZIP archive: {err}"),
        )
    })?;

    let entry_count = archive.len();
    if entry_count == 0 {
        return Err(egms_err(
            "EGMS_INVALID_ARCHIVE",
            "egms.invalid_archive",
            "downloaded EGMS ZIP archive contains no entries",
        ));
    }
    if entry_count > limits.max_entries {
        return Err(egms_err(
            "EGMS_ZIP_BOMB_REJECTED",
            "egms.invalid_archive",
            format!(
                "ZIP archive has {entry_count} entries, exceeding limit {}",
                limits.max_entries
            ),
        ));
    }

    let mut total_uncompressed: u64 = 0;
    let mut buf = vec![0u8; ZIP_VERIFY_CHUNK_BYTES];

    for idx in 0..entry_count {
        let mut entry = archive.by_index(idx).map_err(|err| {
            egms_err(
                "EGMS_INVALID_ARCHIVE",
                "egms.invalid_archive",
                format!("corrupt ZIP entry #{idx}: {err}"),
            )
        })?;
        if entry.encrypted() {
            return Err(egms_err(
                "EGMS_INVALID_ARCHIVE",
                "egms.invalid_archive",
                "encrypted ZIP entries are not permitted",
            ));
        }
        let raw_name = entry
            .name()
            .map_err(|_| {
                egms_err(
                    "EGMS_UNSAFE_ZIP_ENTRY",
                    "egms.invalid_archive",
                    "ZIP entry name is not valid UTF-8",
                )
            })?
            .into_owned();
        validate_zip_entry_path(&raw_name)?;
        if entry.enclosed_name().is_none() {
            return Err(egms_err(
                "EGMS_UNSAFE_ZIP_ENTRY",
                "egms.invalid_archive",
                format!("ZIP entry failed enclosed_name check: '{raw_name}'"),
            ));
        }

        let is_dir = entry.is_dir();
        if entry.is_symlink()
            || entry.unix_mode().is_some_and(|mode| {
                let ftype = mode & 0o170_000;
                if is_dir {
                    ftype != 0 && ftype != 0o040_000
                } else {
                    ftype != 0 && ftype != 0o100_000
                }
            })
        {
            return Err(egms_err(
                "EGMS_UNSAFE_ZIP_ENTRY",
                "egms.invalid_archive",
                format!("ZIP entry must not be a symlink or special file: '{raw_name}'"),
            ));
        }

        let declared_size = entry.size();
        let compressed_size = entry.compressed_size();
        if declared_size > limits.max_uncompressed_bytes {
            return Err(egms_err(
                "EGMS_ZIP_BOMB_REJECTED",
                "egms.invalid_archive",
                format!(
                    "ZIP entry '{raw_name}' declared size {declared_size} exceeds limit {}",
                    limits.max_uncompressed_bytes
                ),
            ));
        }
        if exceeds_compression_ratio(declared_size, compressed_size, limits.max_compression_ratio) {
            return Err(egms_err(
                "EGMS_ZIP_BOMB_REJECTED",
                "egms.invalid_archive",
                format!(
                    "ZIP entry '{raw_name}' compression ratio exceeds limit {}:1",
                    limits.max_compression_ratio
                ),
            ));
        }

        if is_dir {
            continue;
        }

        let mut actual_entry_bytes: u64 = 0;
        loop {
            let remaining_budget = limits
                .max_uncompressed_bytes
                .saturating_sub(total_uncompressed);
            let read_len = entry
                .by_ref()
                .take(remaining_budget.saturating_add(1).min(buf.len() as u64))
                .read(&mut buf)
                .map_err(|err| {
                    egms_err(
                        "EGMS_INVALID_ARCHIVE",
                        "egms.invalid_archive",
                        format!("failed reading ZIP entry '{raw_name}': {err}"),
                    )
                })?;
            if read_len == 0 {
                break;
            }
            actual_entry_bytes = actual_entry_bytes.saturating_add(read_len as u64);
            total_uncompressed = total_uncompressed.saturating_add(read_len as u64);
            if total_uncompressed > limits.max_uncompressed_bytes {
                return Err(egms_err(
                    "EGMS_ZIP_BOMB_REJECTED",
                    "egms.invalid_archive",
                    format!(
                        "actual uncompressed ZIP size exceeds limit {}",
                        limits.max_uncompressed_bytes
                    ),
                ));
            }
            if exceeds_compression_ratio(
                actual_entry_bytes,
                compressed_size,
                limits.max_compression_ratio,
            ) {
                return Err(egms_err(
                    "EGMS_ZIP_BOMB_REJECTED",
                    "egms.invalid_archive",
                    format!(
                        "ZIP entry '{raw_name}' streaming compression ratio exceeds limit {}:1",
                        limits.max_compression_ratio
                    ),
                ));
            }
        }

        if exceeds_compression_ratio(
            actual_entry_bytes,
            compressed_size,
            limits.max_compression_ratio,
        ) {
            return Err(egms_err(
                "EGMS_ZIP_BOMB_REJECTED",
                "egms.invalid_archive",
                format!(
                    "ZIP entry '{raw_name}' actual compression ratio exceeds limit {}:1",
                    limits.max_compression_ratio
                ),
            ));
        }
    }

    Ok(ValidatedZipSummary {
        entry_count,
        total_uncompressed_bytes: total_uncompressed,
    })
}

fn validate_absolute_no_dot_path(candidate: &Path) -> Result<(), ShellError> {
    let raw = candidate.to_string_lossy();
    if raw.is_empty()
        || raw.len() > 1024
        || raw.chars().any(char::is_control)
        || !candidate.is_absolute()
        || candidate
            .components()
            .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Err(egms_err(
            "EGMS_WORKSPACE_UNAVAILABLE",
            "egms.invalid_request",
            "workspace root must be an absolute path without '.' or '..' segments",
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn is_macos_system_root_alias(prefix: &Path) -> bool {
    let expected = match prefix.to_str() {
        Some("/var") => "private/var",
        Some("/tmp") => "private/tmp",
        Some("/etc") => "private/etc",
        _ => return false,
    };
    fs::read_link(prefix)
        .ok()
        .is_some_and(|target| target == Path::new(expected))
}

fn verify_every_existing_ancestor_non_symlink(path: &Path) -> Result<(), ShellError> {
    let mut prefix = PathBuf::new();
    for component in path.components() {
        prefix.push(component.as_os_str());
        let Ok(meta) = fs::symlink_metadata(&prefix) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            #[cfg(target_os = "macos")]
            if is_macos_system_root_alias(&prefix) {
                continue;
            }
            return Err(egms_err(
                "EGMS_SYMLINK_REJECTED",
                "egms.invalid_request",
                "workspace root path contains a symlink ancestor",
            ));
        }
        if !meta.is_dir() {
            return Err(egms_err(
                "EGMS_SYMLINK_REJECTED",
                "egms.invalid_request",
                "workspace root path contains a non-directory ancestor",
            ));
        }
    }
    Ok(())
}

/// Validates an absolute workspace root candidate without creating directories,
/// rejecting dangling symlinks, symlink ancestors, direct symlink roots,
/// non-directory ancestors, and sensitive locations before and after
/// canonicalizing the nearest existing ancestor.
fn preflight_workspace_root(workspace_root: &Path) -> Result<(PathBuf, Vec<OsString>), ShellError> {
    validate_absolute_no_dot_path(workspace_root)?;
    if crate::local_file_actions::sensitive_reason(workspace_root) {
        return Err(egms_err(
            "EGMS_SYMLINK_REJECTED",
            "egms.invalid_request",
            "workspace root targets a sensitive location",
        ));
    }
    verify_every_existing_ancestor_non_symlink(workspace_root)?;

    let mut existing: &Path = workspace_root;
    let mut tail: Vec<OsString> = Vec::new();
    while !existing.exists() {
        if fs::symlink_metadata(existing).is_ok() {
            return Err(egms_err(
                "EGMS_SYMLINK_REJECTED",
                "egms.invalid_request",
                "workspace root path contains a dangling symlink",
            ));
        }
        let name = existing.file_name().ok_or_else(|| {
            egms_err(
                "EGMS_WORKSPACE_UNAVAILABLE",
                "egms.invalid_request",
                "workspace root has no existing parent directory",
            )
        })?;
        tail.push(name.to_os_string());
        existing = existing.parent().ok_or_else(|| {
            egms_err(
                "EGMS_WORKSPACE_UNAVAILABLE",
                "egms.invalid_request",
                "workspace root has no existing parent directory",
            )
        })?;
    }

    let existing_meta = fs::symlink_metadata(existing).map_err(|err| {
        egms_err(
            "EGMS_WORKSPACE_UNAVAILABLE",
            "egms.invalid_request",
            format!("workspace root ancestor unavailable: {err}"),
        )
    })?;
    if existing_meta.file_type().is_symlink() || !existing_meta.is_dir() {
        return Err(egms_err(
            "EGMS_SYMLINK_REJECTED",
            "egms.invalid_request",
            "workspace root or nearest existing ancestor must be a real non-symlink directory",
        ));
    }

    let ancestor_canon = fs::canonicalize(existing).map_err(|err| {
        egms_err(
            "EGMS_WORKSPACE_UNAVAILABLE",
            "egms.invalid_request",
            format!("failed to canonicalize workspace root ancestor: {err}"),
        )
    })?;
    if crate::local_file_actions::sensitive_reason(&ancestor_canon) {
        return Err(egms_err(
            "EGMS_SYMLINK_REJECTED",
            "egms.invalid_request",
            "canonical workspace root ancestor targets a sensitive location",
        ));
    }

    let mut projected = ancestor_canon.clone();
    for seg in tail.iter().rev() {
        projected.push(seg);
    }
    if crate::local_file_actions::sensitive_reason(&projected) {
        return Err(egms_err(
            "EGMS_SYMLINK_REJECTED",
            "egms.invalid_request",
            "canonical workspace root targets a sensitive location",
        ));
    }

    Ok((ancestor_canon, tail))
}

pub(crate) fn resolve_egms_download_root(
    ws_root_dir: Option<&str>,
    default_export_root: Option<&str>,
) -> Result<PathBuf, ShellError> {
    if let Some(root) = ws_root_dir.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(root);
        validate_absolute_no_dot_path(&candidate)?;
        let (ancestor_canon, tail) = preflight_workspace_root(&candidate)?;
        let mut rebuilt = ancestor_canon;
        for seg in tail.into_iter().rev() {
            rebuilt.push(seg);
        }
        return Ok(rebuilt);
    }
    let resolved =
        crate::local_file_actions::resolve_workbench_export_directory(None, default_export_root)
            .map_err(|code| {
                egms_err(
                    "EGMS_WORKSPACE_UNAVAILABLE",
                    "egms.invalid_request",
                    format!("failed to resolve authorized EGMS download root: {code}"),
                )
            })?;
    validate_absolute_no_dot_path(&resolved)?;
    Ok(resolved)
}

pub(crate) fn resolve_workspace_egms_root(
    ws: &insar_agent::WorkspaceRecord,
    default_export_root: Option<&str>,
) -> Result<PathBuf, ShellError> {
    let clean_default = default_export_root.map(str::trim).filter(|s| !s.is_empty());
    if ws.archived {
        return Err(egms_err(
            "EGMS_WORKSPACE_UNAVAILABLE",
            "egms.invalid_request",
            "requested workspace is archived",
        ));
    }
    if !ws.is_default {
        let Some(root_str) = ws
            .root_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(egms_err(
                "EGMS_WORKSPACE_UNAVAILABLE",
                "egms.invalid_request",
                "requested non-default workspace has no configured root directory",
            ));
        };
        return resolve_egms_download_root(Some(root_str), None);
    }
    resolve_egms_download_root(ws.root_dir.as_deref(), clean_default)
}

/// Resolves an explicitly requested workspace (failing closed when missing or
/// archived) or falls back to the active workspace strictly when no explicit
/// `workspace_id` was supplied.
pub(crate) fn resolve_explicit_or_active_workspace_for_egms(
    store: &insar_agent::TaskStore,
    data_root: Option<&Path>,
    explicit_ws_id: Option<&str>,
    active_fallback_ws_id: Option<&str>,
    default_export_root: Option<&str>,
) -> Result<(String, PathBuf), ShellError> {
    let ws_id = if let Some(explicit) = explicit_ws_id.map(str::trim).filter(|s| !s.is_empty()) {
        explicit.to_owned()
    } else {
        crate::workspace_commands::resolve_active_workspace_id_for_aoi(
            store,
            data_root,
            active_fallback_ws_id,
        )
        .ok_or_else(|| {
            egms_err(
                "EGMS_WORKSPACE_UNAVAILABLE",
                "egms.invalid_request",
                "no active workspace available for EGMS download",
            )
        })?
    };

    let ws = store
        .get_workspace(&ws_id)
        .map_err(|_| {
            egms_err(
                "EGMS_WORKSPACE_UNAVAILABLE",
                "egms.invalid_request",
                "failed to load workspace metadata",
            )
        })?
        .ok_or_else(|| {
            egms_err(
                "EGMS_WORKSPACE_UNAVAILABLE",
                "egms.invalid_request",
                format!("workspace '{ws_id}' not found"),
            )
        })?;
    if ws.archived {
        return Err(egms_err(
            "EGMS_WORKSPACE_UNAVAILABLE",
            "egms.invalid_request",
            format!("workspace '{ws_id}' is archived"),
        ));
    }
    let root = resolve_workspace_egms_root(&ws, default_export_root)?;
    Ok((ws_id, root))
}

fn ensure_confined_egms_dir(workspace_root: &Path) -> Result<PathBuf, ShellError> {
    let (mut root_cursor, tail) = preflight_workspace_root(workspace_root)?;
    for seg in tail.into_iter().rev() {
        root_cursor.push(seg);
        match fs::symlink_metadata(&root_cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(egms_err(
                        "EGMS_SYMLINK_REJECTED",
                        "egms.invalid_request",
                        "workspace root segment must be a real non-symlink directory",
                    ));
                }
            }
            Err(_) => {
                fs::create_dir(&root_cursor).map_err(|err| {
                    egms_err(
                        "EGMS_IO_ERROR",
                        "egms.invalid_request",
                        format!("failed to create workspace root directory: {err}"),
                    )
                })?;
            }
        }
    }

    let root_canon = fs::canonicalize(&root_cursor).map_err(|err| {
        egms_err(
            "EGMS_WORKSPACE_UNAVAILABLE",
            "egms.invalid_request",
            format!("failed to canonicalize workspace root: {err}"),
        )
    })?;
    if crate::local_file_actions::sensitive_reason(&root_canon) {
        return Err(egms_err(
            "EGMS_SYMLINK_REJECTED",
            "egms.invalid_request",
            "canonical workspace root targets a sensitive location",
        ));
    }

    let mut cursor = root_canon.clone();
    for seg in ["downloads", "egms"] {
        cursor.push(seg);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(egms_err(
                        "EGMS_SYMLINK_REJECTED",
                        "egms.invalid_request",
                        format!("EGMS download path segment '{seg}' must not be a symlink"),
                    ));
                }
                if !meta.is_dir() {
                    return Err(egms_err(
                        "EGMS_IO_ERROR",
                        "egms.invalid_request",
                        format!("EGMS download path segment '{seg}' exists and is not a directory"),
                    ));
                }
            }
            Err(_) => {
                fs::create_dir(&cursor).map_err(|err| {
                    egms_err(
                        "EGMS_IO_ERROR",
                        "egms.invalid_request",
                        format!("failed to create EGMS download directory '{seg}': {err}"),
                    )
                })?;
            }
        }
    }

    let dest_dir_canon = fs::canonicalize(&cursor).map_err(|err| {
        egms_err(
            "EGMS_IO_ERROR",
            "egms.invalid_request",
            format!("failed to canonicalize EGMS download directory: {err}"),
        )
    })?;
    if !dest_dir_canon.starts_with(&root_canon)
        || crate::local_file_actions::sensitive_reason(&dest_dir_canon)
    {
        return Err(egms_err(
            "EGMS_SYMLINK_REJECTED",
            "egms.invalid_request",
            "EGMS download directory escapes workspace root or targets a sensitive location",
        ));
    }
    Ok(dest_dir_canon)
}

fn build_disambiguated_filename(base_filename: &str, attempt: u32) -> String {
    if attempt == 1 {
        return base_filename.to_owned();
    }
    let path = Path::new(base_filename);
    match (
        path.file_stem().and_then(|s| s.to_str()),
        path.extension().and_then(|e| e.to_str()),
    ) {
        (Some(stem), Some(ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}_{attempt}.{ext}")
        }
        _ => format!("{base_filename}_{attempt}"),
    }
}

fn copy_partial_into_new_file(partial_path: &Path, dest_path: &Path) -> io::Result<()> {
    let mut src = fs::File::open(partial_path)?;
    let mut dst = open_create_new_nofollow(dest_path)?;
    let copy_res = (|| -> io::Result<()> {
        io::copy(&mut src, &mut dst)?;
        dst.sync_all()
    })();
    if copy_res.is_err() {
        drop(dst);
        let _ = fs::remove_file(dest_path);
    }
    copy_res
}

fn create_staging_file(
    dest_dir: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<StagingFileGuard, ShellError> {
    let seq = PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let partial_path = dest_dir.join(format!(".{filename}.{}.{seq}.partial", std::process::id()));
    let mut file = open_create_new_nofollow(&partial_path).map_err(|err| {
        egms_err(
            "EGMS_IO_ERROR",
            "egms.invalid_request",
            format!("failed to create staging file: {err}"),
        )
    })?;
    let guard = StagingFileGuard::new(partial_path, &file);
    file.write_all(bytes).map_err(|err| {
        egms_err(
            "EGMS_IO_ERROR",
            "egms.invalid_request",
            format!("failed to write staging file: {err}"),
        )
    })?;
    file.sync_all().map_err(|err| {
        egms_err(
            "EGMS_IO_ERROR",
            "egms.invalid_request",
            format!("failed to sync staging file: {err}"),
        )
    })?;
    Ok(guard)
}

fn publish_partial_file_without_clobber(
    dest_dir: &Path,
    guard: StagingFileGuard,
    base_filename: &str,
) -> Result<(PathBuf, String), ShellError> {
    let Some(partial_path) = guard.path().map(Path::to_path_buf) else {
        return Err(egms_err(
            "EGMS_IO_ERROR",
            "egms.invalid_request",
            "missing staging file path",
        ));
    };
    for attempt in 1..=MAX_COLLISION_ATTEMPTS {
        let candidate_name = build_disambiguated_filename(base_filename, attempt);
        let candidate_path = dest_dir.join(&candidate_name);

        if let Ok(meta) = fs::symlink_metadata(&candidate_path) {
            if meta.file_type().is_symlink() || meta.is_dir() {
                return Err(egms_err(
                    "EGMS_SYMLINK_REJECTED",
                    "egms.invalid_request",
                    "destination file path must not be a symlink or directory",
                ));
            }
            continue;
        }

        match fs::hard_link(&partial_path, &candidate_path) {
            Ok(()) => {
                // `guard` drop removes ONLY our owned partial staging file.
                return Ok((candidate_path, candidate_name));
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                if let Ok(meta) = fs::symlink_metadata(&candidate_path) {
                    if meta.file_type().is_symlink() || meta.is_dir() {
                        return Err(egms_err(
                            "EGMS_SYMLINK_REJECTED",
                            "egms.invalid_request",
                            "destination file path must not be a symlink or directory",
                        ));
                    }
                }
                continue;
            }
            Err(_) => match copy_partial_into_new_file(&partial_path, &candidate_path) {
                Ok(()) => {
                    return Ok((candidate_path, candidate_name));
                }
                Err(copy_err) if copy_err.kind() == io::ErrorKind::AlreadyExists => {
                    if let Ok(meta) = fs::symlink_metadata(&candidate_path) {
                        if meta.file_type().is_symlink() || meta.is_dir() {
                            return Err(egms_err(
                                "EGMS_SYMLINK_REJECTED",
                                "egms.invalid_request",
                                "destination file path must not be a symlink or directory",
                            ));
                        }
                    }
                    continue;
                }
                Err(copy_err) => {
                    return Err(egms_err(
                        "EGMS_IO_ERROR",
                        "egms.invalid_request",
                        format!("failed to publish EGMS archive: {copy_err}"),
                    ));
                }
            },
        }
    }
    Err(egms_err(
        "EGMS_IO_ERROR",
        "egms.invalid_request",
        "exhausted filename collision attempts in downloads/egms/",
    ))
}

fn write_bytes_atomic_new(
    dest_dir: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<(PathBuf, String), ShellError> {
    let guard = create_staging_file(dest_dir, filename, bytes)?;
    publish_partial_file_without_clobber(dest_dir, guard, filename)
}

/// Publishes a `.meta.json` sidecar atomically without clobbering any existing
/// file or symlink (`hard_link` / `create_new(true)` only; never `fs::rename`).
fn write_exact_sidecar_atomic_no_clobber(
    dest_dir: &Path,
    sidecar_filename: &str,
    bytes: &[u8],
) -> Result<PathBuf, ShellError> {
    let sidecar_path = dest_dir.join(sidecar_filename);
    if fs::symlink_metadata(&sidecar_path).is_ok() {
        return Err(egms_err(
            "EGMS_IO_ERROR",
            "egms.invalid_request",
            "sidecar destination already exists; refusing to overwrite",
        ));
    }
    let guard = create_staging_file(dest_dir, sidecar_filename, bytes)?;
    let Some(partial_path) = guard.path().map(Path::to_path_buf) else {
        return Err(egms_err(
            "EGMS_IO_ERROR",
            "egms.invalid_request",
            "missing sidecar staging file",
        ));
    };
    match fs::hard_link(&partial_path, &sidecar_path) {
        Ok(()) => Ok(sidecar_path),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(egms_err(
            "EGMS_IO_ERROR",
            "egms.invalid_request",
            "sidecar destination already exists; refusing to overwrite",
        )),
        Err(_) => match copy_partial_into_new_file(&partial_path, &sidecar_path) {
            Ok(()) => Ok(sidecar_path),
            Err(copy_err) => Err(egms_err(
                "EGMS_IO_ERROR",
                "egms.invalid_request",
                format!("failed to publish sidecar file without clobbering: {copy_err}"),
            )),
        },
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(crate) fn download_egms_tile_core(
    workspace_id: &str,
    workspace_root: &Path,
    request: &EgmsDownloadTileRequest,
    proxy_policy: ProxyPolicy,
    config: Option<EgmsClientConfig>,
    explicit_key: Option<&ClmsServiceKey>,
    zip_limits: ZipLimits,
) -> Result<EgmsDownloadTileResult, ShellError> {
    // 1. Validate inputs, download URL, and workspace root WITHOUT creating
    //    directories or touching credentials (zero side effects before rejection).
    let clean_filename = sanitize_egms_zip_filename(&request.filename)?;
    let tile_id = validate_optional_token(request.tile_id.as_deref(), "tile_id")?;
    let query_id = validate_optional_token(request.query_id.as_deref(), "query_id")?;
    let cfg = config.unwrap_or_else(|| EgmsClientConfig {
        proxy_policy,
        max_download_bytes: DEFAULT_MAX_DOWNLOAD_BYTES,
        ..EgmsClientConfig::default()
    });
    let client = EgmsClient::new(cfg).map_err(map_egms_error)?;
    let resolved_url = resolve_egms_download_url(
        client.base_url(),
        request.download_url.as_deref(),
        query_id.as_deref(),
        &clean_filename,
    )?;
    let _ = preflight_workspace_root(workspace_root)?;

    // 2. Fetch bounded ZIP bytes through host-pinned EgmsClient.
    let bytes = match explicit_key {
        Some(key) => client
            .fetch_download_bytes(key, &resolved_url)
            .map_err(map_egms_error)?,
        None => {
            let key = load_service_key_for_execution(client.config().allow_loopback_http)?;
            client
                .fetch_download_bytes(&key, &resolved_url)
                .map_err(map_egms_error)?
        }
    };

    // 3. Strictly validate ZIP structure, entry paths, symlinks, and bomb caps.
    let zip_summary = validate_egms_zip_bytes(&bytes, zip_limits)?;
    let digest = sha256_hex(&bytes);
    let retrieved_at_utc = Utc::now().to_rfc3339();
    let canonical_source_url = canonical_url_without_query(&resolved_url);

    // 4. Create confined `<workspace_root>/downloads/egms/` directory only after
    //    download and ZIP validation succeed, then publish ZIP + sidecar atomically.
    let dest_dir = ensure_confined_egms_dir(workspace_root)?;
    let (published_path, published_name) =
        write_bytes_atomic_new(&dest_dir, &clean_filename, &bytes)?;

    let sidecar_filename = format!("{published_name}{EGMS_SIDECAR_SUFFIX}");
    let sidecar_json = serde_json::json!({
        "schema_version": "eostage.egms.attribution.v1",
        "attribution": EGMS_ATTRIBUTION,
        "provenance": OFFICIAL_EGMS_PROVENANCE,
        "canonical_download_url": canonical_source_url,
        "filename": published_name,
        "sha256": digest,
        "bytes_written": bytes.len() as u64,
        "zip_entries": zip_summary.entry_count,
        "zip_uncompressed_bytes": zip_summary.total_uncompressed_bytes,
        "retrieved_at_utc": retrieved_at_utc,
        "caller_supplied_metadata": {
            "tile_id": tile_id,
            "level": request.level.map(EgmsLevel::as_str),
            "release": request.release.map(EgmsRelease::as_str),
            "query_id": query_id,
            "metadata_verified": false,
        },
        "modified": false,
        "eu_endorsement": false,
    });
    let sidecar_bytes = serde_json::to_vec_pretty(&sidecar_json).map_err(|err| {
        let _ = fs::remove_file(&published_path);
        egms_err(
            "EGMS_IO_ERROR",
            "egms.invalid_request",
            format!("failed to serialize attribution sidecar: {err}"),
        )
    })?;
    let sidecar_path =
        match write_exact_sidecar_atomic_no_clobber(&dest_dir, &sidecar_filename, &sidecar_bytes) {
            Ok(path) => path,
            Err(err) => {
                let _ = fs::remove_file(&published_path);
                return Err(err);
            }
        };

    let display_saved = crate::local_file_actions::windows_display_path(&published_path);
    let display_sidecar = crate::local_file_actions::windows_display_path(&sidecar_path);

    Ok(EgmsDownloadTileResult {
        workspace_id: workspace_id.to_owned(),
        saved_path: display_saved.to_string_lossy().into_owned(),
        relative_path: format!("downloads/egms/{published_name}"),
        sidecar_path: display_sidecar.to_string_lossy().into_owned(),
        sidecar_relative_path: format!("downloads/egms/{sidecar_filename}"),
        filename: published_name,
        bytes_written: bytes.len() as u64,
        sha256: digest,
        zip_entries: zip_summary.entry_count,
        zip_uncompressed_bytes: zip_summary.total_uncompressed_bytes,
        provenance: OFFICIAL_EGMS_PROVENANCE.to_owned(),
        attribution: EGMS_ATTRIBUTION.to_owned(),
        retrieved_at_utc,
    })
}

#[tauri::command]
pub async fn egms_credential_status(
    window: WebviewWindow,
    _state: State<'_, ApplicationServiceState>,
) -> Result<EgmsCredentialStatusResponse, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(
        move || build_credential_status(desktop_clms_egms_status()),
    )
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))
}

#[tauri::command]
pub async fn egms_credential_save(
    window: WebviewWindow,
    _state: State<'_, ApplicationServiceState>,
    raw_json: String,
) -> Result<EgmsCredentialStatusResponse, ShellError> {
    let raw = Zeroizing::new(raw_json);
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        store_desktop_clms_egms_service_key(raw.as_str()).map_err(|err| {
            egms_err(
                err.code(),
                "egms.credential_invalid",
                "failed to validate or store CLMS EGMS service key JSON",
            )
        })?;
        Ok(build_credential_status(desktop_clms_egms_status()))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn egms_credential_clear(
    window: WebviewWindow,
    _state: State<'_, ApplicationServiceState>,
) -> Result<EgmsCredentialStatusResponse, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        clear_desktop_clms_egms().map_err(|err| {
            egms_err(
                err.code(),
                "egms.credential_unavailable",
                "failed to clear CLMS EGMS service key",
            )
        })?;
        Ok(build_credential_status(desktop_clms_egms_status()))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn egms_search_tiles(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: EgmsSearchTilesRequest,
) -> Result<EgmsSearchTilesResponse, ShellError> {
    validate_application_window(&window)?;
    if request.limit == Some(0) {
        return Err(egms_err(
            "EGMS_INVALID_REQUEST",
            "egms.invalid_request",
            "limit must be at least 1 when specified",
        ));
    }
    let proxy_policy = state.ordinary_proxy_policy();
    tauri::async_runtime::spawn_blocking(move || {
        search_egms_tiles_core(&request, proxy_policy, None, None)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn egms_download_tile(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: EgmsDownloadTileRequest,
) -> Result<EgmsDownloadTileResult, ShellError> {
    validate_application_window(&window)?;
    let clean_filename = sanitize_egms_zip_filename(&request.filename)?;
    let _ = validate_optional_token(request.tile_id.as_deref(), "tile_id")?;
    let query_id = validate_optional_token(request.query_id.as_deref(), "query_id")?;
    let default_base = Url::parse(insar_provider::egms::EGMS_ARCHIVE_API_BASE_URL)
        .map_err(|err| egms_err("EGMS_BLOCKED_URL", "egms.blocked_url", err.to_string()))?;
    let _ = resolve_egms_download_url(
        &default_base,
        request.download_url.as_deref(),
        query_id.as_deref(),
        &clean_filename,
    )?;

    let proxy_policy = state.ordinary_proxy_policy();
    let default_export_root = crate::agent::default_agent_export_root(&state);
    let app = window.app_handle().clone();

    tauri::async_runtime::spawn_blocking(move || {
        let agent_state = app.state::<AgentHostState>();
        let data_root = agent_state.application().data_root();
        let explicit_ws_id = request
            .workspace_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let active_fallback_ws_id = if explicit_ws_id.is_none() {
            agent_state
                .host()
                .ok()
                .and_then(|h| h.active_workspace_id())
        } else {
            None
        };
        let (workspace_id, workspace_root) = agent_state
            .application()
            .with_store(|store| {
                resolve_explicit_or_active_workspace_for_egms(
                    store,
                    data_root.as_deref(),
                    explicit_ws_id.as_deref(),
                    active_fallback_ws_id.as_deref(),
                    default_export_root.as_deref(),
                )
            })
            .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;

        let res = download_egms_tile_core(
            &workspace_id,
            &workspace_root,
            &request,
            proxy_policy,
            None,
            None,
            ZipLimits::default(),
        )?;

        let saved_path = PathBuf::from(&res.saved_path);
        let sidecar_path = PathBuf::from(&res.sidecar_path);
        agent_state.record_exported_file(saved_path.clone());
        agent_state.record_exported_file(sidecar_path);
        if let (Some(parent), Some(verified_dirs)) = (
            saved_path.parent(),
            app.try_state::<crate::local_file_actions::VerifiedLocalOutputDirectories>(),
        ) {
            verified_dirs.record(parent);
        }
        Ok(res)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn make_zip(entries: &[(&str, &[u8], Option<u32>, CompressionMethod)]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut buf);
            for &(name, data, unix_mode, method) in entries {
                let mut opts = SimpleFileOptions::default().compression_method(method);
                if let Some(mode) = unix_mode {
                    opts = opts.unix_permissions(mode);
                }
                writer.start_file(name, opts).expect("start zip entry");
                writer.write_all(data).expect("write zip entry");
            }
            writer.finish().expect("finish zip");
        }
        buf.into_inner()
    }

    #[test]
    fn sanitize_egms_zip_filename_rejects_traversal_and_non_zip() {
        assert_eq!(
            sanitize_egms_zip_filename("EGMS_L3_E40N20_100km_U_2020_2025_1.zip").unwrap(),
            "EGMS_L3_E40N20_100km_U_2020_2025_1.zip"
        );
        for bad in [
            "",
            "../evil.zip",
            "sub/evil.zip",
            "sub\\evil.zip",
            "C:evil.zip",
            "CON.zip",
            "evil.csv",
            "evil\0.zip",
            "evil\n.zip",
        ] {
            assert!(
                sanitize_egms_zip_filename(bad).is_err(),
                "expected rejection for '{bad}'"
            );
        }
    }

    #[test]
    fn build_credential_status_never_echoes_unexpected_strings() {
        let s1 = build_credential_status("set".to_owned());
        assert!(s1.configured);
        assert_eq!(s1.status, "set");
        assert_eq!(s1.keyring_service, CLMS_EGMS_KEYRING_SERVICE);

        let s2 = build_credential_status("none".to_owned());
        assert!(!s2.configured);
        assert_eq!(s2.status, "none");

        let s3 = build_credential_status("secret-leak-should-never-pass".to_owned());
        assert!(!s3.configured);
        assert_eq!(s3.status, "unavailable");
    }

    #[test]
    fn resolve_egms_download_url_handles_redacted_and_stripped_query_id() {
        let base = Url::parse("https://egms.land.copernicus.eu/insar-api/archive").unwrap();
        let rebuilt = resolve_egms_download_url(
            &base,
            Some("[redacted]"),
            Some("qid-42"),
            "EGMS_L3_E40N20_100km_U_2020_2025_1.zip",
        )
        .expect("rebuilds from redacted url");
        assert_eq!(
            rebuilt,
            "https://egms.land.copernicus.eu/insar-api/archive/download/EGMS_L3_E40N20_100km_U_2020_2025_1.zip?id=qid-42"
        );

        let stripped = resolve_egms_download_url(
            &base,
            Some("https://egms.land.copernicus.eu/insar-api/archive/download/EGMS_L3_E40N20_100km_U_2020_2025_1.zip"),
            Some("qid-99"),
            "EGMS_L3_E40N20_100km_U_2020_2025_1.zip",
        )
        .expect("rebuilds when safe_value stripped query");
        assert!(stripped.ends_with("?id=qid-99"));

        assert!(resolve_egms_download_url(
            &base,
            Some("https://evil.example.org/insar-api/archive/download/tile.zip"),
            Some("qid-99"),
            "tile.zip",
        )
        .is_err());

        assert!(resolve_egms_download_url(&base, None, None, "tile.zip").is_err());
    }

    #[test]
    fn exceeds_compression_ratio_is_exact_and_overflow_safe() {
        let compressed = 20_000u64;
        assert!(!exceeds_compression_ratio(
            compressed * 100,
            compressed,
            100
        ));
        assert!(exceeds_compression_ratio(
            compressed * 100 + 1,
            compressed,
            100
        ));
        assert!(exceeds_compression_ratio(
            compressed * 100 + (compressed * 9) / 10,
            compressed,
            100
        ));
        assert!(exceeds_compression_ratio(2 * 1024 * 1024, 0, 100));
        assert!(exceeds_compression_ratio(u64::MAX, u64::MAX / 200, 100));
    }

    #[test]
    fn parse_egms_aoi_polygons_preserves_multipolygon_features_and_holes() {
        let multi = serde_json::json!({
            "type": "MultiPolygon",
            "coordinates": [
                [
                    [[10.0, 43.0], [11.0, 43.0], [11.0, 44.0], [10.0, 44.0], [10.0, 43.0]],
                    [[10.2, 43.2], [10.8, 43.2], [10.8, 43.8], [10.2, 43.8], [10.2, 43.2]]
                ],
                [
                    [[13.0, 45.0], [14.0, 45.0], [14.0, 46.0], [13.0, 46.0], [13.0, 45.0]]
                ]
            ]
        });
        let polys = parse_egms_aoi_polygons(None, Some(&multi)).expect("multi polygon parses");
        assert_eq!(polys.len(), 2);
        assert_eq!(polys[0].holes.len(), 1);
        assert!(polys[1].holes.is_empty());

        let fc = serde_json::json!({
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "properties": {},
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[10.0, 43.0], [10.5, 43.0], [10.5, 43.5], [10.0, 43.5], [10.0, 43.0]]]
                    }
                },
                {
                    "type": "Feature",
                    "properties": {},
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[12.0, 44.0], [12.5, 44.0], [12.5, 44.5], [12.0, 44.5], [12.0, 44.0]]]
                    }
                }
            ]
        });
        let fc_polys = parse_egms_aoi_polygons(None, Some(&fc)).expect("feature collection parses");
        assert_eq!(fc_polys.len(), 2);

        let point = serde_json::json!({"type": "Point", "coordinates": [10.0, 43.0]});
        assert!(parse_egms_aoi_polygons(None, Some(&point)).is_err());
    }

    #[test]
    fn validate_egms_zip_bytes_accepts_valid_and_rejects_traversal_symlinks_and_bombs() {
        let valid = make_zip(&[(
            "EGMS_L3_E40N20_100km_U_2020_2025_1.csv",
            b"pid,mean_velocity\n1,2.3\n",
            Some(0o100_644),
            CompressionMethod::Deflated,
        )]);
        let summary = validate_egms_zip_bytes(&valid, ZipLimits::default()).expect("valid zip");
        assert_eq!(summary.entry_count, 1);
        assert_eq!(summary.total_uncompressed_bytes, 24);

        let traversal = make_zip(&[(
            "../escape.csv",
            b"bad",
            Some(0o100_644),
            CompressionMethod::Stored,
        )]);
        assert!(validate_egms_zip_bytes(&traversal, ZipLimits::default()).is_err());

        let symlink = {
            let mut buf = Cursor::new(Vec::new());
            {
                let mut writer = ZipWriter::new(&mut buf);
                writer
                    .add_symlink(
                        "link.csv",
                        "/etc/passwd",
                        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
                    )
                    .expect("add symlink entry");
                writer.finish().expect("finish symlink zip");
            }
            buf.into_inner()
        };
        let symlink_err = validate_egms_zip_bytes(&symlink, ZipLimits::default())
            .expect_err("symlink entry must be rejected");
        assert_eq!(symlink_err.code, "EGMS_UNSAFE_ZIP_ENTRY");

        // Entry count cap
        let too_many = make_zip(&[
            ("a.csv", b"1", Some(0o100_644), CompressionMethod::Stored),
            ("b.csv", b"2", Some(0o100_644), CompressionMethod::Stored),
        ]);
        assert!(validate_egms_zip_bytes(
            &too_many,
            ZipLimits {
                max_entries: 1,
                ..ZipLimits::default()
            }
        )
        .is_err());

        // Zip bomb uncompressed size & ratio cap (2 MiB of zeros compresses > 100:1)
        let zeros = vec![0u8; 2 * 1024 * 1024];
        let bomb = make_zip(&[(
            "bomb.csv",
            &zeros,
            Some(0o100_644),
            CompressionMethod::Deflated,
        )]);
        assert!(validate_egms_zip_bytes(&bomb, ZipLimits::default()).is_err());
        assert!(validate_egms_zip_bytes(
            &bomb,
            ZipLimits {
                max_entries: 10,
                max_uncompressed_bytes: 1024 * 1024,
                max_compression_ratio: 10_000,
            }
        )
        .is_err());
    }

    #[test]
    fn ensure_confined_egms_dir_rejects_symlink_and_initializes_uncreated_root() {
        let base = std::env::temp_dir().join(format!(
            "eostage-egms-symlink-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ws = base.join("ws");
        let outside = base.join("outside");
        fs::create_dir_all(ws.join("downloads")).unwrap();
        fs::create_dir_all(&outside).unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, ws.join("downloads").join("egms")).unwrap();
            let err = ensure_confined_egms_dir(&ws).unwrap_err();
            assert_eq!(err.code, "EGMS_SYMLINK_REJECTED");
        }

        // Uncreated workspace root initializes cleanly under safe parent
        let fresh_ws = base.join("uncreated-ws");
        let created = ensure_confined_egms_dir(&fresh_ws).expect("uncreated root initializes");
        assert!(created.ends_with("uncreated-ws/downloads/egms"));
        assert!(created.is_dir());

        // Relative / traversal workspace root rejected
        assert!(resolve_egms_download_root(Some("relative/ws"), None).is_err());
        assert!(resolve_egms_download_root(Some("/tmp/../etc"), None).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sidecar_atomic_no_clobber_refuses_overwrite_of_existing_file_or_symlink() {
        let base = std::env::temp_dir().join(format!(
            "eostage-egms-sidecar-noclobber-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let path = write_exact_sidecar_atomic_no_clobber(&base, "tile.zip.meta.json", b"{}")
            .expect("first sidecar succeeds");
        assert!(path.exists());
        assert!(
            write_exact_sidecar_atomic_no_clobber(&base, "tile.zip.meta.json", b"{\"x\":1}")
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), b"{}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn download_egms_tile_rejects_invalid_url_before_creating_dirs() {
        let base = std::env::temp_dir().join(format!(
            "eostage-egms-zerosideeffect-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let req = EgmsDownloadTileRequest {
            download_url: Some(
                "https://evil.example.org/insar-api/archive/download/tile.zip?id=1".to_owned(),
            ),
            filename: "tile.zip".to_owned(),
            workspace_id: None,
            tile_id: None,
            level: Some(EgmsLevel::L3),
            release: Some(EgmsRelease::R2020_2025),
            query_id: None,
        };
        let err = download_egms_tile_core(
            "ws-1",
            &base,
            &req,
            ProxyPolicy::Direct,
            None,
            None,
            ZipLimits::default(),
        )
        .unwrap_err();
        assert_eq!(err.code, "EGMS_BLOCKED_URL");
        assert!(!base.join("downloads").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn explicit_unknown_or_archived_workspace_fails_closed() {
        let base = std::env::temp_dir().join(format!(
            "eostage-egms-ws-failclosed-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let mut store =
            insar_agent::session::TaskStore::open(base.join("store.sqlite")).expect("open store");
        let archived_root = base.join("archived-ws");
        let scratch_root = base.join("scratch");
        let now = Utc::now().to_rfc3339();
        let ws = store
            .create_workspace(&insar_agent::CreateWorkspaceRequest {
                workspace_id: "ws-archived-test".to_owned(),
                name: "Archived".to_owned(),
                slug: "archived".to_owned(),
                root_dir: Some(archived_root.to_string_lossy().into_owned()),
                scratch_root: scratch_root.to_string_lossy().into_owned(),
                default_target_id: Some("local".to_owned()),
                timestamp: now.clone(),
            })
            .expect("create workspace");
        store
            .archive_workspace(&ws.workspace_id, true, &now)
            .expect("archive");

        let missing = resolve_explicit_or_active_workspace_for_egms(
            &store,
            Some(&base),
            Some("ws-does-not-exist"),
            None,
            None,
        )
        .unwrap_err();
        let archived = resolve_explicit_or_active_workspace_for_egms(
            &store,
            Some(&base),
            Some(&ws.workspace_id),
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(missing.code, "EGMS_WORKSPACE_UNAVAILABLE");
        assert_eq!(archived.code, "EGMS_WORKSPACE_UNAVAILABLE");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn search_limit_zero_and_symlink_ancestor_and_staging_identity_guards() {
        // 1. limit == Some(0) rejected before auth/network
        let zero_limit_req = EgmsSearchTilesRequest {
            bbox: Some([11.0, 43.0, 12.0, 44.0]),
            aoi_geojson: None,
            level: Some(EgmsLevel::L3),
            levels: Vec::new(),
            release: Some(EgmsRelease::R2020_2025),
            direction: None,
            directions: Vec::new(),
            swath: None,
            swaths: Vec::new(),
            ortho_component: None,
            ortho_components: Vec::new(),
            relative_orbits: Vec::new(),
            burst_cycles: Vec::new(),
            limit: Some(0),
            include_community_preview: true,
            community_country_code: None,
        };
        assert_eq!(
            build_egms_search_requests(&zero_limit_req)
                .unwrap_err()
                .code,
            "EGMS_INVALID_REQUEST"
        );

        let base = std::env::temp_dir().join(format!(
            "eostage-egms-r2-hardenings-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let real_parent = base.join("real-parent");
        fs::create_dir_all(&real_parent).unwrap();

        // 2. Existing symlink ancestor rejected even when leaf workspace is uncreated
        #[cfg(unix)]
        {
            let link_parent = base.join("link-parent");
            std::os::unix::fs::symlink(&real_parent, &link_parent).unwrap();
            let err = preflight_workspace_root(&link_parent.join("uncreated-leaf")).unwrap_err();
            assert_eq!(err.code, "EGMS_SYMLINK_REJECTED");

            // 3. StagingFileGuard refuses to delete a file swapped to a different inode
            let stage_path = real_parent.join("stage.partial");
            let guard = create_staging_file(&real_parent, "stage", b"original").unwrap();
            let created_path = guard.path().unwrap().to_path_buf();
            fs::rename(&created_path, &stage_path).unwrap();
            fs::write(&created_path, b"replacement-owned-by-other").unwrap();
            drop(guard);
            assert!(
                created_path.exists(),
                "guard must not delete a replaced file with a different inode"
            );
            assert_eq!(
                fs::read(&created_path).unwrap(),
                b"replacement-owned-by-other"
            );
        }

        let _ = fs::remove_dir_all(&base);
    }
}
