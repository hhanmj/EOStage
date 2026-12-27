//! Typed specification, validation, SSRF/allowlist guards, and deterministic
//! resume fingerprinting for async XYZ / Wayback tile download tasks.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::geodata_tools::wayback;
use crate::geodata_tools::{
    check_no_symlink_ancestors_io, extract_geojson_polygon_rings, is_gcj02_tile_source,
    transform_rings_wgs84_to_gcj02, validate_custom_tile_headers,
    validate_optional_absolute_output_path, validate_wgs84_bbox, xyz_source_max_zoom,
};

pub const XYZ_TILE_TASK_DATASET: &str = "xyz_tiles";
pub const XYZ_TILE_DEFAULT_CONCURRENCY: usize = 6;
pub const XYZ_TILE_MAX_CONCURRENCY: usize = 16;
pub const XYZ_TILE_DEFAULT_MAX_QPS: f64 = 24.0;
pub const XYZ_TILE_MAX_QPS_LIMIT: f64 = 128.0;
pub const XYZ_TILE_MAX_ZOOM_LIMIT: u32 = 22;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XyzExportFormat {
    Pmtiles,
    Mbtiles,
    RawFolder,
    Zip,
    Gtiff,
}

impl XyzExportFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pmtiles => "pmtiles",
            Self::Mbtiles => "mbtiles",
            Self::RawFolder => "raw_folder",
            Self::Zip => "zip",
            Self::Gtiff => "gtiff",
        }
    }

    pub fn parse_alias(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pmtiles" | "pmtiles_v2" | "pmtiles_v3" => Ok(Self::Pmtiles),
            "mbtiles" => Ok(Self::Mbtiles),
            "raw_folder" | "raw" | "folder" | "tiles" | "directory" => Ok(Self::RawFolder),
            "zip" => Ok(Self::Zip),
            "gtiff" | "geotiff" | "tif" | "tiff" => Ok(Self::Gtiff),
            other => Err(format!(
                "XYZ_UNSUPPORTED_EXPORT_FORMAT: unsupported export_format '{other}' (expected pmtiles | mbtiles | raw_folder | zip | gtiff)"
            )),
        }
    }

    pub fn is_slice1_native(self) -> bool {
        matches!(self, Self::Pmtiles | Self::Mbtiles | Self::RawFolder)
    }

    pub fn default_extension(self) -> Option<&'static str> {
        match self {
            Self::Pmtiles => Some("pmtiles"),
            Self::Mbtiles => Some("mbtiles"),
            Self::RawFolder => None,
            Self::Zip => Some("zip"),
            Self::Gtiff => Some("tif"),
        }
    }
}

fn default_resume_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct XyzTileTaskSpec {
    pub source_key: String,
    #[serde(default)]
    pub wayback_release: Option<String>,
    #[serde(default)]
    pub custom_url_template: Option<String>,
    pub bbox: [f64; 4],
    #[serde(default)]
    pub aoi_polygon_rings: Option<Vec<Vec<[f64; 2]>>>,
    #[serde(default)]
    pub aoi_geojson: Option<serde_json::Value>,
    pub zoom_levels: Vec<u32>,
    pub export_format: XyzExportFormat,
    pub output_dir: String,
    #[serde(default)]
    pub output_name: Option<String>,
    #[serde(default)]
    pub max_qps: Option<f64>,
    #[serde(default)]
    pub concurrency: Option<usize>,
    #[serde(default = "default_resume_true")]
    pub resume: bool,
    #[serde(default)]
    pub custom_headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing)]
    pub(crate) allow_loopback_for_test: bool,
}

#[derive(Clone, Debug)]
pub struct ResolvedXyzTileSpec {
    pub raw_spec: XyzTileTaskSpec,
    pub effective_source_key: String,
    pub custom_url_template: String,
    pub bbox: [f64; 4],
    pub polygon_rings: Option<Vec<Vec<[f64; 2]>>>,
    pub zoom_levels: Vec<u32>,
    pub export_format: XyzExportFormat,
    pub output_dir: PathBuf,
    pub output_path: PathBuf,
    pub max_qps: f64,
    pub concurrency: usize,
    pub resume: bool,
    pub validated_headers: Vec<(String, String)>,
    pub display_name: String,
    pub resume_fingerprint: String,
    pub is_gcj02: bool,
    pub allow_loopback_for_test: bool,
}

impl XyzTileTaskSpec {
    pub fn validate_and_resolve(&self) -> Result<ResolvedXyzTileSpec, String> {
        let bbox = validate_wgs84_bbox(self.bbox)?;

        // Resolve source key (including optional explicit wayback_release).
        let raw_source = self.source_key.trim();
        let effective_source_key = if let Some(rel) = self
            .wayback_release
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if wayback::parse_wayback_version_id(raw_source).is_some() {
                raw_source.to_owned()
            } else if rel.chars().all(|c| c.is_ascii_digit()) {
                format!("wayback_{rel}")
            } else if wayback::parse_wayback_version_id(rel).is_some() {
                rel.to_owned()
            } else {
                return Err(format!(
                    "XYZ_INVALID_WAYBACK_RELEASE: wayback_release '{rel}' must be a numeric release ID"
                ));
            }
        } else if raw_source.is_empty() {
            return Err("XYZ_MISSING_SOURCE_KEY: source_key must not be empty".to_owned());
        } else {
            raw_source.to_owned()
        };

        // Validate custom URL template when custom source or explicitly provided.
        let is_custom = matches!(
            effective_source_key.to_ascii_lowercase().as_str(),
            "custom" | "custom_xyz" | "custom_tms"
        );
        let custom_url_template = match self
            .custom_url_template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(tpl) => validate_custom_url_template(tpl, self.allow_loopback_for_test)?,
            None if is_custom => {
                return Err(
                    "XYZ_MISSING_CUSTOM_TEMPLATE: custom_url_template is required for custom XYZ sources"
                        .to_owned(),
                );
            }
            None => String::new(),
        };

        // Validate zoom levels.
        if self.zoom_levels.is_empty() {
            return Err("XYZ_EMPTY_ZOOM_LEVELS: at least one zoom level is required".to_owned());
        }
        let max_source_zoom = if is_custom {
            XYZ_TILE_MAX_ZOOM_LIMIT
        } else {
            xyz_source_max_zoom(&effective_source_key).min(XYZ_TILE_MAX_ZOOM_LIMIT)
        };
        let mut zoom_levels = self.zoom_levels.clone();
        zoom_levels.sort_unstable();
        zoom_levels.dedup();
        for &z in &zoom_levels {
            if z > max_source_zoom {
                return Err(format!(
                    "XYZ_ZOOM_OUT_OF_RANGE: zoom level {z} exceeds maximum {max_source_zoom} for source '{effective_source_key}'"
                ));
            }
        }

        // Validate output directory (absolute, no `..`, no symlink ancestors).
        let out_dir_trimmed = self.output_dir.trim();
        if out_dir_trimmed.is_empty() {
            return Err("XYZ_MISSING_OUTPUT_DIR: output_dir must not be empty".to_owned());
        }
        validate_optional_absolute_output_path(Some(out_dir_trimmed), "XYZ_TILE_OUTPUT_DIR")?;
        let output_dir = PathBuf::from(out_dir_trimmed);
        if output_dir
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err("XYZ_INVALID_OUTPUT_DIR: output_dir must not contain '..'".to_owned());
        }
        if output_dir.exists() {
            let meta = std::fs::symlink_metadata(&output_dir).map_err(|err| {
                format!("XYZ_OUTPUT_DIR_METADATA_FAILED: cannot inspect output_dir: {err}")
            })?;
            if meta.file_type().is_symlink() {
                return Err("XYZ_OUTPUT_DIR_SYMLINK: output_dir must not be a symlink".to_owned());
            }
            if !meta.is_dir() {
                return Err("XYZ_OUTPUT_DIR_NOT_DIR: output_dir must be a directory".to_owned());
            }
        }
        check_no_symlink_ancestors_io(&output_dir.join("probe.tmp"), "XYZ_TILE_OUTPUT_DIR")?;

        // Validate custom HTTP headers.
        let (raw_headers, _header_names) =
            validate_custom_tile_headers(self.custom_headers.as_ref())?;
        let mut validated_headers = Vec::with_capacity(raw_headers.len());
        for (name, value) in raw_headers {
            let val_str = value.to_str().map_err(|e| {
                format!(
                    "XYZ_INVALID_HEADER_VALUE: header '{}' is not valid ASCII: {e}",
                    name.as_str()
                )
            })?;
            validated_headers.push((name.as_str().to_owned(), val_str.to_owned()));
        }

        // Validate rate limit and concurrency.
        let max_qps = match self.max_qps {
            Some(qps) if qps.is_finite() && qps > 0.0 => qps.clamp(0.5, XYZ_TILE_MAX_QPS_LIMIT),
            Some(_) => {
                return Err(
                    "XYZ_INVALID_MAX_QPS: max_qps must be a finite positive number".to_owned(),
                );
            }
            None => XYZ_TILE_DEFAULT_MAX_QPS,
        };
        let concurrency = self
            .concurrency
            .unwrap_or(XYZ_TILE_DEFAULT_CONCURRENCY)
            .clamp(1, XYZ_TILE_MAX_CONCURRENCY);

        // Extract and optionally transform AOI polygon rings.
        let is_gcj02 = is_gcj02_tile_source(&effective_source_key, &custom_url_template);
        let raw_rings = if let Some(rings) = &self.aoi_polygon_rings {
            let filtered: Vec<Vec<[f64; 2]>> =
                rings.iter().filter(|r| r.len() >= 3).cloned().collect();
            if filtered.is_empty() {
                None
            } else {
                Some(filtered)
            }
        } else if let Some(gj) = &self.aoi_geojson {
            let extracted = extract_geojson_polygon_rings(gj);
            if extracted.is_empty() {
                None
            } else {
                Some(extracted)
            }
        } else {
            None
        };
        let polygon_rings = raw_rings.map(|rings| {
            if is_gcj02 {
                transform_rings_wgs84_to_gcj02(&rings)
            } else {
                rings
            }
        });

        let resume_fingerprint = compute_resume_fingerprint(
            &effective_source_key,
            &custom_url_template,
            bbox,
            polygon_rings.as_deref(),
            &zoom_levels,
            self.export_format,
        );

        let default_stem = format!(
            "{}_z{}-z{}_{}",
            sanitize_output_stem(&effective_source_key),
            zoom_levels.first().copied().unwrap_or(0),
            zoom_levels.last().copied().unwrap_or(0),
            &resume_fingerprint[..10]
        );
        let stem = self
            .output_name
            .as_deref()
            .map(sanitize_output_stem)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_stem);

        let output_path = match self.export_format.default_extension() {
            Some(ext) => {
                let suffix = format!(".{ext}");
                if stem.to_ascii_lowercase().ends_with(&suffix) {
                    output_dir.join(&stem)
                } else {
                    output_dir.join(format!("{stem}{suffix}"))
                }
            }
            None => output_dir.join(&stem),
        };

        let display_name = self
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                let z_min = zoom_levels.first().copied().unwrap_or(0);
                let z_max = zoom_levels.last().copied().unwrap_or(0);
                format!(
                    "XYZ {} (Z{}-Z{}, {})",
                    effective_source_key,
                    z_min,
                    z_max,
                    self.export_format.as_str()
                )
            });

        Ok(ResolvedXyzTileSpec {
            raw_spec: self.clone(),
            effective_source_key,
            custom_url_template,
            bbox,
            polygon_rings,
            zoom_levels,
            export_format: self.export_format,
            output_dir,
            output_path,
            max_qps,
            concurrency,
            resume: self.resume,
            validated_headers,
            display_name,
            resume_fingerprint,
            is_gcj02,
            allow_loopback_for_test: self.allow_loopback_for_test,
        })
    }
}

pub fn validate_custom_url_template(raw: &str, allow_loopback: bool) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err(
            "XYZ_INVALID_CUSTOM_TEMPLATE: URL template must be between 1 and 2048 characters"
                .to_owned(),
        );
    }
    let has_xyz = (trimmed.contains("{z}") || trimmed.contains("{Z}"))
        && (trimmed.contains("{x}") || trimmed.contains("{X}"))
        && (trimmed.contains("{y}")
            || trimmed.contains("{Y}")
            || trimmed.contains("{-y}")
            || trimmed.contains("{-Y}"));
    let has_quadkey = trimmed.contains("{q}") || trimmed.contains("{Q}");
    if !has_xyz && !has_quadkey {
        return Err(
            "XYZ_INVALID_CUSTOM_TEMPLATE: URL template must contain {z}/{x}/{y} (or {-y}) or {q} placeholders"
                .to_owned(),
        );
    }

    // Substitute dummy values to parse with `reqwest::Url`.
    let sample = trimmed
        .replace("{s}", "a")
        .replace("{S}", "a")
        .replace("{z}", "1")
        .replace("{Z}", "1")
        .replace("{x}", "1")
        .replace("{X}", "1")
        .replace("{-y}", "1")
        .replace("{-Y}", "1")
        .replace("{y}", "1")
        .replace("{Y}", "1")
        .replace("{q}", "0");

    let parsed = reqwest::Url::parse(&sample)
        .map_err(|err| format!("XYZ_INVALID_CUSTOM_TEMPLATE: invalid URL template: {err}"))?;

    validate_url_ssrf(&parsed, allow_loopback)?;
    Ok(trimmed.to_owned())
}

pub fn validate_url_ssrf(url: &reqwest::Url, allow_loopback: bool) -> Result<(), String> {
    match url.scheme() {
        "https" => {}
        "http" => {}
        other => {
            return Err(format!(
                "XYZ_SSRF_BLOCKED_SCHEME: unsupported URL scheme '{other}'"
            ));
        }
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(
            "XYZ_SSRF_EMBEDDED_CREDENTIALS: URL must not contain embedded userinfo credentials"
                .to_owned(),
        );
    }
    let host = url
        .host_str()
        .ok_or_else(|| "XYZ_SSRF_MISSING_HOST: URL must include a host".to_owned())?;
    validate_host_ssrf(host, allow_loopback)
}

pub fn validate_host_ssrf(host: &str, allow_loopback: bool) -> Result<(), String> {
    let clean = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if clean.is_empty() {
        return Err("XYZ_SSRF_MISSING_HOST: host must not be empty".to_owned());
    }
    if let Ok(ip) = clean.parse::<IpAddr>() {
        if is_blocked_ip(ip, allow_loopback) {
            return Err(format!(
                "XYZ_SSRF_BLOCKED_IP: host IP '{clean}' is not permitted"
            ));
        }
        return Ok(());
    }
    if clean == "localhost" || clean.ends_with(".localhost") {
        if allow_loopback {
            return Ok(());
        }
        return Err(format!(
            "XYZ_SSRF_BLOCKED_HOST: loopback host '{clean}' is not permitted"
        ));
    }
    if clean.ends_with(".local")
        || clean.ends_with(".internal")
        || clean.ends_with(".arpa")
        || clean == "metadata.google.internal"
    {
        return Err(format!(
            "XYZ_SSRF_BLOCKED_HOST: internal host '{clean}' is not permitted"
        ));
    }
    Ok(())
}

pub fn is_blocked_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                return !allow_loopback;
            }
            let octets = v4.octets();
            v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                // CGNAT 100.64.0.0/10
                || (octets[0] == 100 && (octets[1] & 0b1100_0000) == 64)
                // Cloud metadata 169.254.169.254 (already link-local) & 0.0.0.0/8
                || octets[0] == 0
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return !allow_loopback;
            }
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ip(IpAddr::V4(mapped), allow_loopback);
            }
            let seg0 = v6.segments()[0];
            let is_unique_local = (seg0 & 0xfe00) == 0xfc00;
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            v6.is_unspecified() || v6.is_multicast() || is_unique_local || is_link_local
        }
    }
}

pub fn sanitize_output_stem(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(96));
    let mut prev_underscore = false;
    for ch in raw.trim().chars() {
        let ok = ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.');
        if ok {
            out.push(ch);
            prev_underscore = false;
        } else if !prev_underscore {
            out.push('_');
            prev_underscore = true;
        }
        if out.len() >= 96 {
            break;
        }
    }
    out.trim_matches(|c| c == '_' || c == '.').to_owned()
}

pub fn compute_resume_fingerprint(
    source_key: &str,
    custom_url_template: &str,
    bbox: [f64; 4],
    polygon_rings: Option<&[Vec<[f64; 2]>]>,
    zoom_levels: &[u32],
    export_format: XyzExportFormat,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"xyz_tile_task_v1|");
    hasher.update(source_key.trim().to_ascii_lowercase().as_bytes());
    hasher.update(b"|");
    hasher.update(custom_url_template.trim().as_bytes());
    hasher.update(b"|");
    hasher.update(export_format.as_str().as_bytes());
    hasher.update(b"|");
    for coord in bbox {
        hasher.update(format!("{coord:.6},").as_bytes());
    }
    hasher.update(b"|z:");
    for &z in zoom_levels {
        hasher.update(format!("{z},").as_bytes());
    }
    if let Some(rings) = polygon_rings {
        hasher.update(b"|rings:");
        for ring in rings {
            hasher.update(b"[");
            for &[lon, lat] in ring {
                hasher.update(format!("{lon:.6}:{lat:.6};").as_bytes());
            }
            hasher.update(b"]");
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

pub fn is_safe_existing_file(path: &Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("XYZ_FILE_METADATA_FAILED: {err}"))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "XYZ_SYMLINK_REJECTED: refusing to touch symlink '{}'",
            path.display()
        ));
    }
    Ok(meta.is_file())
}
