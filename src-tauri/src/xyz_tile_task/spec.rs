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
    #[serde(skip)]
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
        let allow_loopback = cfg!(test) && self.allow_loopback_for_test;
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

        // Strict source key allowlist: reject bare 'esri_wayback' without
        // wayback_release and reject unknown source keys instead of silently
        // falling back to a default imagery source.
        if !is_known_source_key(&effective_source_key) {
            return Err(format!(
                "XYZ_UNKNOWN_SOURCE_KEY: unsupported source_key '{effective_source_key}' (use a supported built-in key, 'wayback_<release_id>', or 'custom' with custom_url_template)"
            ));
        }

        // Validate custom URL template when custom source or explicitly provided.
        let is_custom = is_custom_xyz_source_key(&effective_source_key);
        let custom_url_template = match self
            .custom_url_template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(tpl) => validate_custom_url_template(tpl, allow_loopback)?,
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
            effective_xyz_source_max_zoom(&effective_source_key).min(XYZ_TILE_MAX_ZOOM_LIMIT)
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

        // Substitute placeholders before checking GCJ-02 host patterns so
        // templates with `{s}` subdomain placeholders parse cleanly.
        let gcj02_probe_url = if custom_url_template.is_empty() {
            String::new()
        } else {
            substitute_sample_template(&custom_url_template)
        };
        let is_gcj02 = is_gcj02_tile_source(&effective_source_key, &gcj02_probe_url);

        // Extract, validate finite coordinates, and optionally transform AOI
        // polygon rings and bbox into GCJ-02 so cursor bbox and rings share
        // the exact same CRS.
        let raw_rings = if let Some(rings) = &self.aoi_polygon_rings {
            for ring in rings {
                for &[lon, lat] in ring {
                    if !lon.is_finite()
                        || !lat.is_finite()
                        || !(-180.0..=180.0).contains(&lon)
                        || !(-90.0..=90.0).contains(&lat)
                    {
                        return Err(
                            "XYZ_INVALID_POLYGON_COORD: polygon vertices must be finite WGS84 coordinates"
                                .to_owned(),
                        );
                    }
                }
            }
            let filtered: Vec<Vec<[f64; 2]>> =
                rings.iter().filter(|r| r.len() >= 3).cloned().collect();
            if filtered.is_empty() {
                None
            } else {
                Some(filtered)
            }
        } else if let Some(gj) = &self.aoi_geojson {
            let extracted = extract_geojson_polygon_rings(gj);
            for ring in &extracted {
                for &[lon, lat] in ring {
                    if !lon.is_finite()
                        || !lat.is_finite()
                        || !(-180.0..=180.0).contains(&lon)
                        || !(-90.0..=90.0).contains(&lat)
                    {
                        return Err(
                            "XYZ_INVALID_POLYGON_COORD: GeoJSON polygon vertices must be finite WGS84 coordinates"
                                .to_owned(),
                        );
                    }
                }
            }
            if extracted.is_empty() {
                None
            } else {
                Some(extracted)
            }
        } else {
            None
        };
        let resolved_bbox = if is_gcj02 {
            bbox_wgs84_to_gcj02(bbox)
        } else {
            bbox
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
            resolved_bbox,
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
            bbox: resolved_bbox,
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
            allow_loopback_for_test: allow_loopback,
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
    let sample = substitute_sample_template(trimmed);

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

/// Single source of truth for custom XYZ/TMS source keys (case-insensitive).
pub fn is_custom_xyz_source_key(source_key: &str) -> bool {
    matches!(
        source_key.trim().to_ascii_lowercase().as_str(),
        "custom" | "custom_xyz" | "custom_tms"
    )
}

pub fn is_tun_fake_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 198 && (b == 18 || b == 19)
        }
        IpAddr::V6(v6) => v6.to_ipv4_mapped().is_some_and(|v4| {
            let [a, b, ..] = v4.octets();
            a == 198 && (b == 18 || b == 19)
        }),
    }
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
                // RFC 2544 benchmarking / TUN Fake-IP 198.18.0.0/15 (blocked for literal IP URLs)
                || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
                // Reserved 240.0.0.0/4
                || octets[0] >= 240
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
            let segs = v6.segments();
            let seg0 = segs[0];
            let is_unique_local = (seg0 & 0xfe00) == 0xfc00;
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            // NAT64 well-known (64:ff9b::/96) and local-use (64:ff9b:1::/48)
            let is_nat64 = segs[0] == 0x0064
                && segs[1] == 0xff9b
                && (segs[2] == 1 || (segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0));
            // 6to4 (2002::/16) can embed arbitrary private/loopback IPv4 addresses
            let is_6to4 = seg0 == 0x2002;
            // Deprecated IPv4-compatible IPv6 (::/96)
            let is_ipv4_compat = segs[0] == 0
                && segs[1] == 0
                && segs[2] == 0
                && segs[3] == 0
                && segs[4] == 0
                && segs[5] == 0;
            v6.is_unspecified()
                || v6.is_multicast()
                || is_unique_local
                || is_link_local
                || is_nat64
                || is_6to4
                || is_ipv4_compat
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
    let trimmed = out.trim_matches(|c| c == '_' || c == '.');
    if trimmed.is_empty() {
        return String::new();
    }
    let base_before_dot = trimmed.split('.').next().unwrap_or(trimmed);
    if is_windows_reserved_device_name(base_before_dot) {
        return format!("xyz_{trimmed}");
    }
    trimmed.to_owned()
}

fn is_windows_reserved_device_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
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

pub fn substitute_sample_template(trimmed: &str) -> String {
    trimmed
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
        .replace("{q}", "0")
        .replace("{Q}", "0")
        .replace("{tk}", "sample")
        .replace("{token}", "sample")
}

pub fn bbox_wgs84_to_gcj02(bbox: [f64; 4]) -> [f64; 4] {
    let [west, south, east, north] = bbox;
    let mid_lon = (west + east) * 0.5;
    let mid_lat = (south + north) * 0.5;
    let samples = [
        (west, south),
        (east, south),
        (east, north),
        (west, north),
        (mid_lon, south),
        (mid_lon, north),
        (west, mid_lat),
        (east, mid_lat),
    ];
    let mut out_w = f64::INFINITY;
    let mut out_s = f64::INFINITY;
    let mut out_e = f64::NEG_INFINITY;
    let mut out_n = f64::NEG_INFINITY;
    for (lon, lat) in samples {
        let (glon, glat) = insar_gis::transform_coord_pair(
            lon,
            lat,
            insar_gis::LbsCoordSys::Wgs84,
            insar_gis::LbsCoordSys::Gcj02,
        );
        if glon.is_finite() && glat.is_finite() {
            out_w = out_w.min(glon);
            out_e = out_e.max(glon);
            out_s = out_s.min(glat);
            out_n = out_n.max(glat);
        }
    }
    if out_w.is_finite() && out_s.is_finite() && out_e.is_finite() && out_n.is_finite() {
        [
            out_w.clamp(-180.0, 180.0),
            out_s.clamp(-85.051_128_779_806_6, 85.051_128_779_806_6),
            out_e.clamp(-180.0, 180.0),
            out_n.clamp(-85.051_128_779_806_6, 85.051_128_779_806_6),
        ]
    } else {
        bbox
    }
}

pub fn is_known_source_key(source_key: &str) -> bool {
    if wayback::parse_wayback_version_id(source_key).is_some() {
        return true;
    }
    matches!(
        source_key.trim().to_ascii_lowercase().as_str(),
        "custom"
            | "custom_xyz"
            | "custom_tms"
            | "arcgis_satellite"
            | "arcgissatellite"
            | "esri_satellite"
            | "esri"
            | "arcgis_topo"
            | "arcgistopo"
            | "esri_topo"
            | "arcgis_hillshade"
            | "arcgishillshade"
            | "arcgis_hillshade_dark"
            | "arcgishillshadedark"
            | "arcgis_light_gray"
            | "arcgislightgray"
            | "arcgis_dark_gray"
            | "arcgisdarkgray"
            | "arcgis_ocean"
            | "arcgisocean"
            | "arcgis_street"
            | "arcgisstreet"
            | "esri_street"
            | "eox_sentinel2_2024"
            | "eoxsentinel22024"
            | "eox_sentinel2"
            | "eoxsentinel2"
            | "s2cloudless"
            | "eox_black_marble"
            | "eoxblackmarble"
            | "nasa_blue_marble"
            | "nasabluemarble"
            | "blue_marble"
            | "opentopomap"
            | "opentopo"
            | "carto_light"
            | "cartolight"
            | "carto_dark"
            | "cartodark"
            | "google_satellite"
            | "googlesatellite"
            | "google_sat"
            | "google"
            | "google_hybrid"
            | "googlehybrid"
            | "google_map"
            | "googlemap"
            | "google_roadmap"
            | "gaode_satellite"
            | "gaodesatellite"
            | "gaode_sat"
            | "gaode"
            | "autonavi_satellite"
            | "amap_satellite"
            | "amap"
            | "gaode_map"
            | "gaodemap"
            | "gaode_vector"
            | "gaode_vec"
            | "autonavi_vector"
            | "amap_vector"
            | "tianditu_satellite"
            | "tianditusatellite"
            | "tianditu_img"
            | "tianditu_vector"
            | "tiandituvector"
            | "tianditu_vec"
            | "tianditu_terrain"
            | "tiandituterrain"
            | "tianditu_ter"
            | "tianditu_satellite_label"
            | "tianditu_satellite_labels"
            | "tianditusatellitelabel"
            | "tianditu_image_label"
            | "tianditu_cia"
            | "tianditu_vector_label"
            | "tianditu_vector_labels"
            | "tiandituvectorlabel"
            | "tianditu_cva"
            | "tianditu_terrain_label"
            | "tianditu_terrain_labels"
            | "tiandituterrainlabel"
            | "tianditu_cta"
            | "osm"
            | "openstreetmap"
    )
}

pub(crate) fn scientific_basemap_url_template(source_key: &str) -> Option<&'static str> {
    match source_key.trim().to_ascii_lowercase().as_str() {
        "arcgis_hillshade" | "arcgishillshade" => Some(
            "https://server.arcgisonline.com/ArcGIS/rest/services/Elevation/World_Hillshade/MapServer/tile/{z}/{y}/{x}",
        ),
        "arcgis_hillshade_dark" | "arcgishillshadedark" => Some(
            "https://server.arcgisonline.com/ArcGIS/rest/services/Elevation/World_Hillshade_Dark/MapServer/tile/{z}/{y}/{x}",
        ),
        "arcgis_light_gray" | "arcgislightgray" => Some(
            "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Light_Gray_Base/MapServer/tile/{z}/{y}/{x}",
        ),
        "arcgis_dark_gray" | "arcgisdarkgray" => Some(
            "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Dark_Gray_Base/MapServer/tile/{z}/{y}/{x}",
        ),
        "arcgis_ocean" | "arcgisocean" => Some(
            "https://server.arcgisonline.com/ArcGIS/rest/services/Ocean/World_Ocean_Base/MapServer/tile/{z}/{y}/{x}",
        ),
        "eox_black_marble" | "eoxblackmarble" => Some(
            "https://tiles.maps.eox.at/wmts/1.0.0/blackmarble_3857/default/g/{z}/{y}/{x}.jpg",
        ),
        _ => None,
    }
}

pub(crate) fn effective_xyz_source_max_zoom(source_key: &str) -> u32 {
    match source_key.trim().to_ascii_lowercase().as_str() {
        "eox_black_marble" | "eoxblackmarble" => 8,
        "arcgis_ocean" | "arcgisocean" => 13,
        "arcgis_hillshade"
        | "arcgishillshade"
        | "arcgis_hillshade_dark"
        | "arcgishillshadedark"
        | "arcgis_light_gray"
        | "arcgislightgray"
        | "arcgis_dark_gray"
        | "arcgisdarkgray" => 16,
        _ => xyz_source_max_zoom(source_key),
    }
}

pub fn is_tianditu_source_spec(source_key: &str, custom_url_template: &str) -> bool {
    let lower = source_key.trim().to_ascii_lowercase();
    if lower.starts_with("tianditu") {
        return true;
    }
    if !custom_url_template.is_empty() {
        let sample = substitute_sample_template(custom_url_template);
        return crate::geodata_tools::is_tianditu_host(&sample);
    }
    false
}

pub fn xyz_to_quadkey(z: u32, x: u32, y: u32) -> String {
    let z = z.min(26);
    if z == 0 {
        return "0".to_owned();
    }
    let mut out = String::with_capacity(z as usize);
    for i in (1..=z).rev() {
        let mut digit = 0u8;
        let mask = 1u32 << (i - 1);
        if (x & mask) != 0 {
            digit += 1;
        }
        if (y & mask) != 0 {
            digit += 2;
        }
        out.push((b'0' + digit) as char);
    }
    out
}

fn percent_encode_query_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Self-contained URL builder for the async XYZ / Wayback engine supporting
/// `{z}/{Z}`, `{x}/{X}`, `{y}/{Y}`, `{-y}/{-Y}` (and TMS Y for `custom_tms`),
/// `{q}/{Q}` QuadKey, `{s}/{S}`, and percent-encoded `{tk}/{token}`, while
/// delegating already-allowlisted built-in source keys cleanly.
pub fn build_async_xyz_tile_url(
    source_key: &str,
    custom_url_template: &str,
    z: u32,
    x: u32,
    y: u32,
    tianditu_token: &str,
) -> String {
    if let Some(version_id) = wayback::parse_wayback_version_id(source_key) {
        return wayback::wayback_tile_url(version_id, z, x, y);
    }
    let normalized_key = source_key.trim().to_ascii_lowercase();
    if is_custom_xyz_source_key(&normalized_key) && !custom_url_template.is_empty() {
        let tms_y = (1u64 << z.min(26))
            .saturating_sub(1)
            .saturating_sub(u64::from(y));
        let y_for_placeholder = if normalized_key == "custom_tms" {
            tms_y.to_string()
        } else {
            y.to_string()
        };
        let sub = if custom_url_template.contains("t{s}.") || custom_url_template.contains("t{S}.")
        {
            ((x + y) % 8).to_string()
        } else if custom_url_template.contains("mt{s}") || custom_url_template.contains("mt{S}") {
            ((x + y) % 4).to_string()
        } else if custom_url_template.contains("webst0{s}")
            || custom_url_template.contains("webrd0{s}")
            || custom_url_template.contains("webst0{S}")
            || custom_url_template.contains("webrd0{S}")
        {
            (((x + y) % 4) + 1).to_string()
        } else {
            match (x + y) % 3 {
                0 => "a".to_owned(),
                1 => "b".to_owned(),
                _ => "c".to_owned(),
            }
        };
        let quadkey = xyz_to_quadkey(z, x, y);
        let encoded_tk = percent_encode_query_value(tianditu_token);
        return custom_url_template
            .replace("{z}", &z.to_string())
            .replace("{Z}", &z.to_string())
            .replace("{x}", &x.to_string())
            .replace("{X}", &x.to_string())
            .replace("{-y}", &tms_y.to_string())
            .replace("{-Y}", &tms_y.to_string())
            .replace("{y}", &y_for_placeholder)
            .replace("{Y}", &y_for_placeholder)
            .replace("{q}", &quadkey)
            .replace("{Q}", &quadkey)
            .replace("{s}", &sub)
            .replace("{S}", &sub)
            .replace("{tk}", &encoded_tk)
            .replace("{token}", &encoded_tk);
    }
    if let Some(scientific_template) = scientific_basemap_url_template(&normalized_key) {
        return scientific_template
            .replace("{z}", &z.to_string())
            .replace("{y}", &y.to_string())
            .replace("{x}", &x.to_string());
    }
    crate::geodata_tools::build_xyz_tile_url(
        source_key,
        custom_url_template,
        z,
        x,
        y,
        tianditu_token,
    )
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

/// Map an internal XYZ / Wayback source key to a clean human-readable provider label
/// for Download Center persistence so raw snake_case tokens never leak into UI cards.
pub fn human_xyz_provider_label(source_key: &str) -> String {
    let trimmed = source_key.trim();
    if wayback::parse_wayback_version_id(trimmed).is_some()
        || trimmed.eq_ignore_ascii_case("esri_wayback")
    {
        return "Esri Wayback".to_owned();
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "arcgis_satellite" | "arcgissatellite" | "esri_satellite" | "esri" => {
            "Esri World Imagery".to_owned()
        }
        "arcgis_topo" | "arcgistopo" | "esri_topo" => "Esri World Topo".to_owned(),
        "arcgis_hillshade" | "arcgishillshade" => "Esri World Hillshade".to_owned(),
        "arcgis_hillshade_dark" | "arcgishillshadedark" => "Esri World Hillshade Dark".to_owned(),
        "arcgis_light_gray" | "arcgislightgray" => "Esri Light Gray Canvas".to_owned(),
        "arcgis_dark_gray" | "arcgisdarkgray" => "Esri Dark Gray Canvas".to_owned(),
        "arcgis_ocean" | "arcgisocean" => "Esri World Ocean".to_owned(),
        "arcgis_street" | "arcgisstreet" | "esri_street" => "Esri World Street".to_owned(),
        "eox_sentinel2_2024" | "eoxsentinel22024" | "eox_sentinel2" | "eoxsentinel2"
        | "s2cloudless" => "EOX Sentinel-2 Cloudless".to_owned(),
        "eox_black_marble" | "eoxblackmarble" => "EOX Black Marble".to_owned(),
        "nasa_blue_marble" | "nasabluemarble" | "blue_marble" => "NASA Blue Marble".to_owned(),
        "opentopomap" | "opentopo" => "OpenTopoMap".to_owned(),
        "carto_light" | "cartolight" => "CARTO Positron".to_owned(),
        "carto_dark" | "cartodark" => "CARTO Dark Matter".to_owned(),
        "google_satellite" | "googlesatellite" | "google_sat" => "Google Satellite".to_owned(),
        "google_hybrid" | "googlehybrid" => "Google Hybrid".to_owned(),
        "google_map" | "googlemap" => "Google Map".to_owned(),
        "gaode_satellite" | "gaodesatellite" => "Gaode Satellite".to_owned(),
        "gaode_map" | "gaodemap" => "Gaode Map".to_owned(),
        "tianditu_satellite" | "tianditusatellite" | "tianditu_img" => {
            "Tianditu Imagery".to_owned()
        }
        "tianditu_vector" | "tiandituvector" | "tianditu_vec" => "Tianditu Vector".to_owned(),
        "osm" | "osm_standard" | "openstreetmap" => "OpenStreetMap".to_owned(),
        "custom" | "custom_xyz" | "custom_tms" => "Custom XYZ".to_owned(),
        _ => "XYZ Tiles".to_owned(),
    }
}

/// Convert an Agent `open_geodata_query` request for `xyz_satellite_tiles` into an
/// async `XyzTileTaskSpec` when the target export format is natively supported by
/// the Slice 1 streaming engine (`pmtiles`, `mbtiles`, `raw_folder`).
///
/// Returns `None` for mosaic / `gtiff` / `zip` / `vrt` requests so they stay on the
/// existing synchronous path until Slice 3 streaming mosaic parity lands.
pub fn try_build_agent_xyz_tile_spec(
    req: &crate::geodata_tools::OpenGeodataQueryRequest,
) -> Option<Result<XyzTileTaskSpec, String>> {
    // Read-only search / preview queries must stay on the synchronous estimator path.
    if req
        .tool_name
        .as_deref()
        .map(str::trim)
        .is_some_and(|t| t.eq_ignore_ascii_case("search") || t.eq_ignore_ascii_case("preview"))
    {
        return None;
    }

    // Label/road overlay compositing requires Slice 3 pixel blending.
    if req
        .overlay_source
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
    {
        return None;
    }

    let raw_spec = req
        .keyword
        .as_deref()
        .or(req.dem_product.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("arcgis_satellite:13");
    let parts: Vec<&str> = raw_spec.split(':').map(str::trim).collect();
    let first_token = parts.first().copied().unwrap_or("arcgis_satellite");
    let source_key = first_token
        .split('|')
        .next()
        .unwrap_or(first_token)
        .trim()
        .to_ascii_lowercase();

    // GCJ-02 tile sources require pixel-level WGS84 rectification (Slice 3).
    if is_gcj02_tile_source(&source_key, "") {
        return None;
    }

    // Detect requested export format and mosaic flag from colon-separated tokens
    // (e.g. `wayback_3692:15:nomosaic:pmtiles` or `arcgis_satellite:14:nomosaic:raw_folder`).
    let mut explicit_format: Option<XyzExportFormat> = None;
    let mut explicitly_mosaic = false;
    let mut parsed_zooms: Vec<u32> = Vec::new();

    for (idx, token) in parts.iter().enumerate().skip(1) {
        let lower = token.to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        if lower == "nomosaic" {
            continue;
        }
        if lower == "raw" || lower == "tiles" {
            explicit_format = Some(XyzExportFormat::RawFolder);
            continue;
        }
        if lower == "mosaic" {
            explicitly_mosaic = true;
            continue;
        }
        if matches!(lower.as_str(), "pmtiles" | "pmtiles_v2" | "pmtiles_v3") {
            explicit_format = Some(XyzExportFormat::Pmtiles);
            continue;
        }
        if lower == "mbtiles" {
            explicit_format = Some(XyzExportFormat::Mbtiles);
            continue;
        }
        if matches!(lower.as_str(), "raw_folder" | "folder" | "directory") {
            explicit_format = Some(XyzExportFormat::RawFolder);
            continue;
        }
        if matches!(
            lower.as_str(),
            "gtiff"
                | "geotiff"
                | "tif"
                | "tiff"
                | "cog"
                | "png"
                | "jpg"
                | "jpeg"
                | "vrt"
                | "zip"
                | "envi"
        ) {
            return None;
        }
        // Parse zoom list token (e.g. "15" or "12,13,14" or "12-14")
        if idx == 1 || parsed_zooms.is_empty() {
            let mut token_zooms = Vec::new();
            let mut all_zoom_parts_valid = true;
            for piece in lower.split(',') {
                let piece = piece.trim().trim_start_matches('z');
                if let Some((a, b)) = piece.split_once('-') {
                    if let (Ok(start), Ok(end)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>())
                    {
                        if start <= end && end <= XYZ_TILE_MAX_ZOOM_LIMIT && end - start <= 10 {
                            for z in start..=end {
                                token_zooms.push(z);
                            }
                            continue;
                        }
                    }
                    all_zoom_parts_valid = false;
                    break;
                } else if let Ok(z) = piece.parse::<u32>() {
                    if z <= XYZ_TILE_MAX_ZOOM_LIMIT {
                        token_zooms.push(z);
                        continue;
                    }
                    all_zoom_parts_valid = false;
                    break;
                } else {
                    all_zoom_parts_valid = false;
                    break;
                }
            }
            if all_zoom_parts_valid && !token_zooms.is_empty() {
                parsed_zooms.extend(token_zooms);
            }
        }
    }

    if explicitly_mosaic {
        return None;
    }

    let export_format = match explicit_format {
        Some(fmt) if fmt.is_slice1_native() => fmt,
        _ => return None,
    };

    if let Some(ref zooms_field) = req.zooms {
        let explicit_zooms: Vec<u32> = zooms_field
            .iter()
            .map(|&z| u32::from(z))
            .filter(|&z| (1..=XYZ_TILE_MAX_ZOOM_LIMIT).contains(&z))
            .collect();
        if !explicit_zooms.is_empty() {
            parsed_zooms = explicit_zooms;
        }
    } else if let Some(zs) = req
        .gee_params
        .as_ref()
        .and_then(|g| g.get("xyz_zooms").or_else(|| g.get("zooms")))
        .and_then(serde_json::Value::as_array)
        .filter(|arr| !arr.is_empty())
    {
        let gee_zooms: Vec<u32> = zs
            .iter()
            .filter_map(|item| item.as_i64())
            .filter(|&z| (1..=XYZ_TILE_MAX_ZOOM_LIMIT as i64).contains(&z))
            .map(|z| z as u32)
            .collect();
        if !gee_zooms.is_empty() {
            parsed_zooms = gee_zooms;
        }
    }
    if parsed_zooms.is_empty() {
        if let Some(y) = req.year {
            if (1..=XYZ_TILE_MAX_ZOOM_LIMIT).contains(&y) {
                parsed_zooms.push(y);
            }
        }
    }
    if parsed_zooms.is_empty() {
        parsed_zooms.push(13);
    }
    parsed_zooms.sort_unstable();
    parsed_zooms.dedup();

    let bbox = match req.bbox {
        Some(b) => b,
        None => {
            return Some(Err(
                "XYZ_MISSING_BBOX: xyz_satellite_tiles download requires a valid WGS84 bbox"
                    .to_owned(),
            ));
        }
    };

    let output_dir = match req
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(dir) => dir.to_owned(),
        None => {
            return Some(Err(
                "XYZ_MISSING_OUTPUT_DIR: output_path is required for xyz_satellite_tiles download"
                    .to_owned(),
            ));
        }
    };

    let wayback_release = wayback::parse_wayback_version_id(&source_key).map(|id| id.to_string());
    let zoom_tag = parsed_zooms
        .iter()
        .map(|z| format!("Z{z}"))
        .collect::<Vec<_>>()
        .join(",");
    let provider_name = human_xyz_provider_label(&source_key);
    let display_name = if let Some(ref rel) = wayback_release {
        format!("{provider_name} #{rel} · {zoom_tag}")
    } else {
        format!("{provider_name} · {zoom_tag}")
    };

    let max_qps = req.max_qps.filter(|&q| q > 0).map(f64::from);
    let resume = req.resume.unwrap_or(true);
    let aoi_geojson = if req.clip_to_aoi == Some(true) {
        req.aoi_geojson.clone()
    } else {
        None
    };

    Some(Ok(XyzTileTaskSpec {
        source_key,
        wayback_release,
        custom_url_template: None,
        bbox,
        aoi_polygon_rings: None,
        aoi_geojson,
        zoom_levels: parsed_zooms,
        export_format,
        output_dir,
        output_name: None,
        max_qps,
        concurrency: None,
        resume,
        custom_headers: None,
        display_name: Some(display_name),
        allow_loopback_for_test: false,
    }))
}
