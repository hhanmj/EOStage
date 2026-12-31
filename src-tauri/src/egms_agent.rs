//! Standalone 7-Primitive EGMS Agent extension tools.
//!
//! 1 read-only tool (`catalog_discover`):
//! - `egms_discover`
//!
//! 1 confirmation-gated side-effect tool (`transfer_job`):
//! - `egms_materialize`
//!
//! Strictly decoupled from `geodata_tools.rs` (0 diff in frozen legacy module).
//! Every tool output passes through `crate::gee_cloud_suite::sanitize_for_agent_trace`.

use std::path::Path;

use insar_agent_model::ToolDescription;
use insar_core::ProxyPolicy;
use insar_provider::egms::{
    ClmsServiceKey, EgmsClientConfig, EgmsDirection, EgmsLevel, EgmsOrthoComponent, EgmsRelease,
    EgmsSwath, EGMS_ARCHIVE_API_BASE_URL,
};
use reqwest::Url;
use serde_json::{json, Value};

use crate::egms_commands::{
    build_egms_search_requests, download_egms_tile_core, resolve_egms_download_url,
    sanitize_egms_zip_filename, search_egms_tiles_core_with_status_override,
    EgmsDownloadTileRequest, EgmsSearchTilesRequest, ZipLimits,
};
use crate::gee_cloud_suite::sanitize_for_agent_trace;

pub const READ_ONLY_TOOLS: &[&str] = &["egms_discover"];
pub const SIDE_EFFECT_TOOLS: &[&str] = &["egms_materialize"];

const MAX_AGENT_LIMIT: usize = 100;
const DEFAULT_AGENT_LIMIT: usize = 25;

pub fn is_egms_tool(tool_id: &str) -> bool {
    READ_ONLY_TOOLS.contains(&tool_id) || SIDE_EFFECT_TOOLS.contains(&tool_id)
}

pub fn is_read_only(tool_id: &str) -> bool {
    READ_ONLY_TOOLS.contains(&tool_id)
}

pub fn is_side_effect(tool_id: &str) -> bool {
    SIDE_EFFECT_TOOLS.contains(&tool_id)
}

fn s_prop(desc: &str) -> Value {
    json!({"type": "string", "description": desc})
}

fn i_prop(desc: &str) -> Value {
    json!({"type": "integer", "description": desc})
}

fn mk_tool(name: &str, desc: &str, props: Value, required: &[&str]) -> ToolDescription {
    ToolDescription {
        name: name.into(),
        description: desc.into(),
        parameters: json!({
            "type": "object",
            "properties": props,
            "required": required,
            "additionalProperties": false,
        }),
    }
}

pub fn extension_tools() -> Vec<ToolDescription> {
    vec![
        mk_tool(
            "egms_discover",
            "Read-only: discover official Copernicus CLMS European Ground Motion Service (EGMS) L2a/L2b bursts or L3 100 km tiles for a European AOI/bbox (default release 2020-2025). Supports opt-in zero-auth Community Preview Mirror hints when explicitly requested.",
            json!({
                "bbox": {
                    "type": "array",
                    "description": "WGS84 [min_lon, min_lat, max_lon, max_lat]. Required unless aoi_geojson is provided.",
                    "items": {"type": "number"},
                    "minItems": 4,
                    "maxItems": 4
                },
                "aoi_geojson": {
                    "type": "object",
                    "description": "Optional GeoJSON Polygon/MultiPolygon/Feature/FeatureCollection for local exact intersection filtering (only bounded WGS84 bbox tiles <= 2.5 deg are sent remotely)."
                },
                "level": {
                    "type": "string",
                    "enum": ["L2a", "L2b", "L3"],
                    "description": "Single EGMS product level (L2a Basic, L2b Calibrated, L3 Ortho)."
                },
                "levels": {
                    "type": "array",
                    "description": "Optional list of EGMS product levels.",
                    "items": {"type": "string", "enum": ["L2a", "L2b", "L3"]}
                },
                "release": {
                    "type": "string",
                    "enum": ["2020-2025", "2020-2024", "2019-2023", "2018-2022", "2015-2021"],
                    "description": "EGMS release generation (default 2020-2025)."
                },
                "direction": {
                    "type": "string",
                    "enum": ["Ascending", "Descending"],
                    "description": "Optional Sentinel-1 pass direction filter for L2a/L2b."
                },
                "swath": {
                    "type": "string",
                    "enum": ["IW1", "IW2", "IW3"],
                    "description": "Optional Sentinel-1 IW sub-swath filter for L2a/L2b."
                },
                "ortho_component": {
                    "type": "string",
                    "enum": ["U", "E"],
                    "description": "Optional L3 Ortho component filter (U Vertical, E East-West)."
                },
                "relative_orbits": {
                    "type": "array",
                    "description": "Optional Sentinel-1 relative orbit numbers.",
                    "items": {"type": "integer", "minimum": 1}
                },
                "limit": i_prop("Maximum tile hits returned (1..=100, default 25)."),
                "include_community_preview": {
                    "type": "boolean",
                    "description": "Opt-in zero-auth Community Preview Mirror (2019-2023, L2a) hint flag; defaults to false and never sends CLMS credentials."
                },
                "community_country_code": s_prop("Optional ISO 2-letter European country code for community preview hints (e.g. IT, DE, FR).")
            }),
            &[],
        ),
        mk_tool(
            "egms_materialize",
            "Confirm-gated (propose_plan required): download a verified official Copernicus CLMS EGMS burst/tile ZIP into <workspace_root>/downloads/egms/ with zip-bomb/symlink checks, SHA-256 digest, and mandatory Copernicus attribution .meta.json sidecar. Provide (query_id, filename) when download_url is omitted or redacted by trace sanitization.",
            json!({
                "download_url": s_prop("Optional verified official EGMS Archive API download URL under https://egms.land.copernicus.eu/insar-api/archive/download/. May be omitted or '[redacted]' when query_id and filename are provided."),
                "filename": s_prop("Safe target .zip filename (no directories, traversal, or control characters)."),
                "tile_id": s_prop("Optional caller-supplied EGMS burst or 100 km tile identifier for provenance sidecar (recorded as unverified caller metadata)."),
                "level": {
                    "type": "string",
                    "enum": ["L2a", "L2b", "L3"],
                    "description": "Optional caller-supplied EGMS product level for provenance sidecar."
                },
                "release": {
                    "type": "string",
                    "enum": ["2020-2025", "2020-2024", "2019-2023", "2018-2022", "2015-2021"],
                    "description": "Optional caller-supplied EGMS release generation for provenance sidecar."
                },
                "query_id": s_prop("Short-lived EGMS query handle returned by egms_discover; required when download_url is omitted, '[redacted]', or missing ?id=."),
                "workspace_id": s_prop("Optional explicit target workspace ID (fails closed if missing or archived).")
            }),
            &["filename"],
        ),
    ]
}

fn err_val(tool_id: &str, code: &str, msg: impl Into<String>) -> Value {
    sanitize_for_agent_trace(&json!({
        "ok": false,
        "tool_id": tool_id,
        "code": code,
        "error": msg.into(),
    }))
}

fn strip_internal_keys(input: &Value) -> Value {
    let mut out = input.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.retain(|k, _| !k.starts_with("_eostage_"));
    }
    out
}

fn parse_discover_request(input: &Value, tool_id: &str) -> Result<EgmsSearchTilesRequest, Value> {
    let clean = strip_internal_keys(input);
    let Some(obj) = clean.as_object() else {
        return Err(err_val(
            tool_id,
            "TOOL_ARGS_INVALID",
            "input must be a JSON object",
        ));
    };

    let bbox = match obj.get("bbox") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let Some(arr) = raw.as_array() else {
                return Err(err_val(
                    tool_id,
                    "TOOL_ARGS_INVALID",
                    "bbox must be a 4-element [min_lon, min_lat, max_lon, max_lat] array",
                ));
            };
            if arr.len() != 4 {
                return Err(err_val(
                    tool_id,
                    "TOOL_ARGS_INVALID",
                    "bbox must contain exactly 4 finite numbers",
                ));
            }
            let (Some(w), Some(s), Some(e), Some(n)) = (
                arr[0].as_f64(),
                arr[1].as_f64(),
                arr[2].as_f64(),
                arr[3].as_f64(),
            ) else {
                return Err(err_val(
                    tool_id,
                    "TOOL_ARGS_INVALID",
                    "bbox coordinates must be finite numbers",
                ));
            };
            Some([w, s, e, n])
        }
    };

    let aoi_geojson = obj.get("aoi_geojson").filter(|v| !v.is_null()).cloned();

    let level: Option<EgmsLevel> = match obj.get("level") {
        None | Some(Value::Null) => None,
        Some(val) => Some(serde_json::from_value(val.clone()).map_err(|err| {
            err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("invalid level: {err}"),
            )
        })?),
    };
    let levels: Vec<EgmsLevel> = match obj.get("levels") {
        None | Some(Value::Null) => Vec::new(),
        Some(val) => serde_json::from_value(val.clone()).map_err(|err| {
            err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("invalid levels: {err}"),
            )
        })?,
    };
    let release: Option<EgmsRelease> = match obj.get("release") {
        None | Some(Value::Null) => None,
        Some(val) => Some(serde_json::from_value(val.clone()).map_err(|err| {
            err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("invalid release: {err}"),
            )
        })?),
    };
    let direction: Option<EgmsDirection> = match obj.get("direction") {
        None | Some(Value::Null) => None,
        Some(val) => Some(serde_json::from_value(val.clone()).map_err(|err| {
            err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("invalid direction: {err}"),
            )
        })?),
    };
    let swath: Option<EgmsSwath> = match obj.get("swath") {
        None | Some(Value::Null) => None,
        Some(val) => Some(serde_json::from_value(val.clone()).map_err(|err| {
            err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("invalid swath: {err}"),
            )
        })?),
    };
    let ortho_component: Option<EgmsOrthoComponent> = match obj.get("ortho_component") {
        None | Some(Value::Null) => None,
        Some(val) => Some(serde_json::from_value(val.clone()).map_err(|err| {
            err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("invalid ortho_component: {err}"),
            )
        })?),
    };
    let relative_orbits: Vec<u16> = match obj.get("relative_orbits") {
        None | Some(Value::Null) => Vec::new(),
        Some(val) => serde_json::from_value(val.clone()).map_err(|err| {
            err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("invalid relative_orbits: {err}"),
            )
        })?,
    };
    let limit = match obj.get("limit") {
        None | Some(Value::Null) => Some(DEFAULT_AGENT_LIMIT),
        Some(val) => {
            let n = val
                .as_u64()
                .filter(|&n| (1..=MAX_AGENT_LIMIT as u64).contains(&n))
                .map(|n| n as usize)
                .ok_or_else(|| {
                    err_val(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        format!("limit must be an integer in 1..={MAX_AGENT_LIMIT}"),
                    )
                })?;
            Some(n)
        }
    };
    let include_community_preview = match obj.get("include_community_preview") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                "include_community_preview must be a boolean",
            ));
        }
    };
    let community_country_code = match obj.get("community_country_code") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                "community_country_code must be a string",
            ));
        }
    };

    let req = EgmsSearchTilesRequest {
        bbox,
        aoi_geojson,
        level,
        levels,
        release,
        direction,
        directions: Vec::new(),
        swath,
        swaths: Vec::new(),
        ortho_component,
        ortho_components: Vec::new(),
        relative_orbits,
        burst_cycles: Vec::new(),
        limit,
        include_community_preview,
        community_country_code,
    };
    let _ = build_egms_search_requests(&req)
        .map_err(|err| err_val(tool_id, &err.code, err.context.unwrap_or(err.message_key)))?;
    Ok(req)
}

fn parse_materialize_request(
    input: &Value,
    tool_id: &str,
    base_url_override: Option<&str>,
) -> Result<EgmsDownloadTileRequest, Value> {
    let clean = strip_internal_keys(input);
    let filename = clean
        .get("filename")
        .and_then(Value::as_str)
        .ok_or_else(|| err_val(tool_id, "TOOL_ARGS_INVALID", "missing required `filename`"))?;
    let clean_filename = sanitize_egms_zip_filename(filename)
        .map_err(|err| err_val(tool_id, &err.code, err.context.unwrap_or(err.message_key)))?;

    let download_url = match clean.get("download_url") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.trim().to_owned()),
        Some(_) => {
            return Err(err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                "download_url must be a string when provided",
            ));
        }
    };
    let query_id = match clean.get("query_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Some(_) => {
            return Err(err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                "query_id must be a string when provided",
            ));
        }
    };

    let base_str = base_url_override.unwrap_or(EGMS_ARCHIVE_API_BASE_URL);
    let base_url = Url::parse(base_str).map_err(|err| {
        err_val(
            tool_id,
            "EGMS_BLOCKED_URL",
            format!("invalid base URL: {err}"),
        )
    })?;
    let resolved_url = resolve_egms_download_url(
        &base_url,
        download_url.as_deref(),
        query_id.as_deref(),
        &clean_filename,
    )
    .map_err(|err| err_val(tool_id, &err.code, err.context.unwrap_or(err.message_key)))?;

    let level: Option<EgmsLevel> = match clean.get("level") {
        None | Some(Value::Null) => None,
        Some(val) => Some(serde_json::from_value(val.clone()).map_err(|err| {
            err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("invalid level: {err}"),
            )
        })?),
    };
    let release: Option<EgmsRelease> = match clean.get("release") {
        None | Some(Value::Null) => None,
        Some(val) => Some(serde_json::from_value(val.clone()).map_err(|err| {
            err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("invalid release: {err}"),
            )
        })?),
    };

    Ok(EgmsDownloadTileRequest {
        download_url: Some(resolved_url),
        filename: clean_filename,
        workspace_id: clean
            .get("workspace_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        tile_id: clean
            .get("tile_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        level,
        release,
        query_id,
    })
}

pub fn validate_input(tool_id: &str, input: &Value) -> Option<Value> {
    if !is_egms_tool(tool_id) {
        return None;
    }
    match tool_id {
        "egms_discover" => parse_discover_request(input, tool_id).err(),
        "egms_materialize" => parse_materialize_request(input, tool_id, None).err(),
        _ => None,
    }
}

pub fn validate_execution_input(tool_id: &str, input: &Value) -> Option<Value> {
    validate_input(tool_id, input)
}

pub fn execute(
    tool_id: &str,
    input: &Value,
    workspace_id: Option<&str>,
    workspace_root: Option<&Path>,
    proxy_policy: ProxyPolicy,
) -> Value {
    execute_with_config(
        tool_id,
        input,
        workspace_id,
        workspace_root,
        proxy_policy,
        None,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_with_config(
    tool_id: &str,
    input: &Value,
    workspace_id: Option<&str>,
    workspace_root: Option<&Path>,
    proxy_policy: ProxyPolicy,
    config: Option<EgmsClientConfig>,
    explicit_key: Option<&ClmsServiceKey>,
    cred_status_override: Option<&str>,
) -> Value {
    let base_url_override = config.as_ref().map(|c| c.archive_base_url.as_str());
    let raw = match tool_id {
        "egms_discover" => {
            let req = match parse_discover_request(input, tool_id) {
                Ok(r) => r,
                Err(e) => return e,
            };
            match search_egms_tiles_core_with_status_override(
                &req,
                proxy_policy,
                config,
                explicit_key,
                cred_status_override,
            ) {
                Ok(res) => match serde_json::to_value(res) {
                    Ok(mut v) => {
                        if let Some(obj) = v.as_object_mut() {
                            obj.insert("tool_id".to_owned(), json!(tool_id));
                        }
                        v
                    }
                    Err(err) => err_val(
                        tool_id,
                        "EGMS_ENCODE_ERROR",
                        format!("failed to serialize search response: {err}"),
                    ),
                },
                Err(err) => err_val(tool_id, &err.code, err.context.unwrap_or(err.message_key)),
            }
        }
        "egms_materialize" => {
            let req = match parse_materialize_request(input, tool_id, base_url_override) {
                Ok(r) => r,
                Err(e) => return e,
            };
            let (Some(ws_id), Some(ws_root)) = (workspace_id, workspace_root) else {
                return err_val(
                    tool_id,
                    "EGMS_WORKSPACE_UNAVAILABLE",
                    "no active workspace available for EGMS materialization",
                );
            };
            match download_egms_tile_core(
                ws_id,
                ws_root,
                &req,
                proxy_policy,
                config,
                explicit_key,
                ZipLimits::default(),
            ) {
                // Omit host-absolute saved_path / sidecar_path from Agent JSON output
                // (matches open_science_materialize).
                Ok(res) => json!({
                    "ok": true,
                    "tool_id": tool_id,
                    "workspace_id": res.workspace_id,
                    "relative_path": res.relative_path,
                    "sidecar_relative_path": res.sidecar_relative_path,
                    "filename": res.filename,
                    "bytes_written": res.bytes_written,
                    "sha256": res.sha256,
                    "zip_entries": res.zip_entries,
                    "zip_uncompressed_bytes": res.zip_uncompressed_bytes,
                    "provenance": res.provenance,
                    "attribution": res.attribution,
                    "retrieved_at_utc": res.retrieved_at_utc,
                }),
                Err(err) => err_val(tool_id, &err.code, err.context.unwrap_or(err.message_key)),
            }
        }
        _ => err_val(tool_id, "TOOL_UNKNOWN", format!("unknown tool '{tool_id}'")),
    };
    sanitize_for_agent_trace(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use insar_provider::egms::{COMMUNITY_MIRROR_PROVENANCE, EGMS_ATTRIBUTION};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn synthetic_test_key(token_uri: &str) -> ClmsServiceKey {
        let mut pem = String::new();
        pem.push_str(&format!("-----{} PRIVATE KEY-----\n", "BEGIN"));
        for line in [
            "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQDsfapImBUnDkoD\n",
            "dRylH9bhSaJonoabIwQDXXZE3zAcgb4nceSe2lMdJk/D9vwDX8DL/AigCuKA8O63\n",
            "IhYlF8G2ya6ku0tnOWOS0XKK3KOPCnTNLhpHmf3ljy6IYoi5zh4Ia4itw4uAGBHN\n",
            "1EHoDieB2rdWTkjY31LYFtFep1tQCr9SN0NoyzlUdvhUURCFVGREqnuGkXrNN/RQ\n",
            "3yATYrRLTfKWstY3gcOgDyAPxHQcjvo7aQhk7e9ph+2ut0gTyXHllOdCnGVhylpT\n",
            "mJm8AFRc9Xd8FdT5G7E39TwzA6+GUMosd2g8TSwv2D3Pt6Rq9hFDcBiySmDs3B/G\n",
            "8QMVuA7jAgMBAAECggEAJBnw50EUJZCoWsvDci+gmWaovMjKap9XSv43Aj+B9DAY\n",
            "K6RWzqsseewxzAwFn6w73cfdNzVCK4XcIye4crQkNbenCe2vjpPzr+N6VVlmPH1P\n",
            "pEzP5TNMT4FijJ5iGd8ttYJY7JHH12eVPDMVVovmmwuc5jdwJm89EdC16Hmq1lZq\n",
            "i5yB7TJT1u1dgVugJBwNmK7CUG8K/REZL7+0ma8iU4ZT9+IGfAgXAmKMxpY3IABR\n",
            "ydF59wVmN0DcP0LFJSDOwrUSt6qtHowMLGcmoj+kLb9jCblSyzqf6f/dIqyYVvaO\n",
            "wVDRKfgLXe+ZP9RJDceIqNFisttGYhjlUhmcD1ne2QKBgQD3hqVMaYDt3YTWka4H\n",
            "VP7xKIfUyEcBDQA1aY2NmSJShBAUHuf/SQ2Fih2UplXb6x8Q7Ic9avUayY/p0X/l\n",
            "4EVcT3wrHKKdKEAW+bB0HwtVyAnEMDe10nXz1RTkI/5Ja/KE8mN1rE10sAn7Y1ZG\n",
            "IcxCaPHugPHC7K2Vq4rvBoP1+QKBgQD0lk5vk+bRkT7cVUFqdRkOOKUGVkO8KbeD\n",
            "7RDmsSvSQt5Vp1lEuu4EXxy/Iq4Zhko82dvtBaGKzFZY1yN9r5U7QI7+evh4RJCA\n",
            "RA8KXSuxE7kHIlqYrqBwds17WB8aJGA/eQLNwkmorxtdmaU+qCH6wRufhcaqyRHh\n",
            "6f05tr7yuwKBgHnddsCaKPnzWBVz/+RoOmRs+gMO37ZqujGR2DlgrX9GucvOM5aC\n",
            "Vv/qMgofoqH1roPcj/DzGd2oYwxRMtDwi/WYxJ9NJ9qMGJG3OOLS7fe71uMagjMo\n",
            "fR4hSHnSJr3rQamm1MT4oeHTUfbMv4sj1LbViFdOcLjxYb0QigSIhquxAoGBAJBk\n",
            "k9WnOSMLXlLxOfdBPhN5OWNuVfqlniOSNuIaQkaVF3D1pOvAd3e5Nt1X+fQzpWwb\n",
            "KYzaQC4Sx/8Ws2sl1zHtwP1XV4yY3b37b+2sZ3jYrekaTOXKYglC+bgRo/ro8rFG\n",
            "HXOfeaDOD5fIdxdwZu8ERex9K3Xz0kzOuKHz0vK1AoGBALm9Z0CNxzW4fIFX7rgR\n",
            "zEaIF7MmZoI7XKUbPGHQSGlaNkPvbZCcFCLo2RI3NA/1XdVRQ/408eYQiSWfYGa4\n",
            "qczQHbBEgIzill46W7UPG99AWMuS8xhUsttW4yFDhzPj2zGlvkWz5ms7GpZVT7ZG\n",
            "a6os0v0aEGkaI6udG9+Mk6Yw\n",
        ] {
            pem.push_str(line);
        }
        pem.push_str(&format!("-----{} PRIVATE KEY-----\n", "END"));
        let doc = json!({
            "client_id": "offline-test-client",
            "user_id": "offline-test-user",
            "token_uri": token_uri,
            "private_key": pem,
        });
        ClmsServiceKey::from_json_with_options(&doc.to_string(), true)
            .expect("synthetic key parses")
    }

    fn make_valid_egms_zip() -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o100_644);
            writer
                .start_file("EGMS_L3_E40N20_100km_U_2020_2025_1.csv", opts)
                .expect("start zip");
            writer
                .write_all(b"pid,mean_velocity\n1,2.5\n")
                .expect("write csv");
            writer.finish().expect("finish zip");
        }
        buf.into_inner()
    }

    #[test]
    fn tool_classification_and_input_validation_fail_closed() {
        assert!(is_egms_tool("egms_discover"));
        assert!(is_egms_tool("egms_materialize"));
        assert!(!is_egms_tool("open_science_discover"));
        assert!(is_read_only("egms_discover"));
        assert!(!is_read_only("egms_materialize"));
        assert!(is_side_effect("egms_materialize"));
        assert!(!is_side_effect("egms_discover"));

        // Missing bbox/aoi_geojson fails closed
        let missing_aoi = validate_input("egms_discover", &json!({"level": "L3"}))
            .expect("missing AOI must fail");
        assert_eq!(missing_aoi["ok"], false);

        // Missing level fails closed
        let missing_lvl =
            validate_input("egms_discover", &json!({"bbox": [11.0, 43.0, 12.0, 44.0]}))
                .expect("missing level must fail");
        assert_eq!(missing_lvl["ok"], false);

        // Disallowed materialize URL fails closed before disk or keyring
        let bad_url = validate_input(
            "egms_materialize",
            &json!({
                "download_url": "https://evil.example.org/insar-api/archive/download/tile.zip?id=1",
                "filename": "tile.zip"
            }),
        )
        .expect("disallowed host must fail");
        assert_eq!(bad_url["ok"], false);
        assert_eq!(bad_url["code"], "EGMS_BLOCKED_URL");

        // Omitted URL without query_id fails closed
        let missing_qid = validate_input("egms_materialize", &json!({"filename": "tile.zip"}))
            .expect("missing url and query_id must fail");
        assert_eq!(missing_qid["ok"], false);

        // Omitted URL WITH query_id succeeds (P1-A)
        assert!(validate_input(
            "egms_materialize",
            &json!({
                "query_id": "qid-valid-1",
                "filename": "EGMS_L3_E40N20_100km_U_2020_2025_1.zip"
            })
        )
        .is_none());

        // Redacted URL WITH query_id succeeds (P1-A)
        assert!(validate_input(
            "egms_materialize",
            &json!({
                "download_url": "[redacted]",
                "query_id": "qid-valid-1",
                "filename": "EGMS_L3_E40N20_100km_U_2020_2025_1.zip"
            })
        )
        .is_none());

        // Traversal filename fails closed
        let bad_file = validate_input(
            "egms_materialize",
            &json!({
                "download_url": "https://egms.land.copernicus.eu/insar-api/archive/download/tile.zip?id=1",
                "filename": "../escape.zip"
            }),
        )
        .expect("traversal filename must fail");
        assert_eq!(bad_file["ok"], false);
        assert_eq!(bad_file["code"], "EGMS_INVALID_FILENAME");
    }

    #[test]
    fn egms_discover_community_preview_is_offline_and_passes_safe_value() {
        // Explicit cred_status_override="none" ensures zero OS keyring or live network access.
        let out = execute_with_config(
            "egms_discover",
            &json!({
                "bbox": [11.0, 43.0, 11.5, 43.5],
                "level": "L2a",
                "release": "2019-2023",
                "include_community_preview": true,
                "community_country_code": "IT"
            }),
            None,
            None,
            ProxyPolicy::Direct,
            None,
            None,
            Some("none"),
        );
        assert_eq!(out["ok"], true);
        // sanitize_for_agent_trace scrubs any key containing "credential".
        assert!(out.get("credential_status").is_none());
        assert_eq!(out["provenance"], COMMUNITY_MIRROR_PROVENANCE);
        assert_eq!(out["community_preview_hints"][0]["country_code"], "IT");
        assert_eq!(
            insar_agent::run::safe_value(&out).expect("egms_discover passes safe_value"),
            out
        );
    }

    #[test]
    fn egms_discover_sanitize_safe_value_to_materialize_end_to_end_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let base_url = format!("http://{addr}/insar-api/archive");
        let token_uri = format!("http://{addr}/@@oauth2-token");
        let tile_filename = "EGMS_L3_E40N20_100km_U_2020_2025_1.zip";
        let zip_bytes = make_valid_egms_zip();
        let search_body = json!({
            "id": "qid-loopback-42",
            "results": [
                {
                    "id": "EGMS_L3_E40N20_100km_U_2020_2025_1",
                    "filename": tile_filename,
                    "level": "L3",
                    "release": "2020-2025",
                    "bbox": [11.0, 43.0, 12.0, 44.0],
                    "download_url": format!("{base_url}/download/{tile_filename}?id=qid-loopback-42"),
                }
            ]
        })
        .to_string();

        let server = thread::spawn(move || {
            // 4 requests: token + search (discover), then token + download (materialize).
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).expect("read req");
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let first_line = req_str.lines().next().unwrap_or_default();
                let (status, content_type, body): (&str, &str, Vec<u8>) =
                    if first_line.starts_with("POST /@@oauth2-token ") {
                        let tok_key = concat!("access", "_token");
                        let tok_val = format!("loopback-{}", "session-value");
                        let payload = json!({
                            tok_key: tok_val,
                            "expires_in": 3600,
                            "token_type": "Bearer",
                        });
                        (
                            "200 OK",
                            "application/json",
                            payload.to_string().into_bytes(),
                        )
                    } else if first_line.starts_with("POST /insar-api/archive/search ") {
                        (
                            "200 OK",
                            "application/json",
                            search_body.as_bytes().to_vec(),
                        )
                    } else if first_line.starts_with(&format!(
                        "GET /insar-api/archive/download/{tile_filename}?id=qid-loopback-42 "
                    )) {
                        ("200 OK", "application/zip", zip_bytes.clone())
                    } else {
                        ("404 Not Found", "text/plain", b"not found".to_vec())
                    };
                let resp_head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(resp_head.as_bytes()).expect("write head");
                stream.write_all(&body).expect("write body");
            }
        });

        let ws_root = std::env::temp_dir().join(format!(
            "eostage-egms-e2e-loopback-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&ws_root).expect("create ws_root");

        let cfg = EgmsClientConfig {
            archive_base_url: base_url.clone(),
            allow_loopback_http: true,
            resolve_dns: false,
            allowed_hosts: vec![addr.ip().to_string()],
            proxy_policy: ProxyPolicy::Direct,
            ..EgmsClientConfig::default()
        };
        let key = synthetic_test_key(&token_uri);

        // 1. Discover official tile hit, then pass through trace sanitizer and safe_value.
        let discovered = execute_with_config(
            "egms_discover",
            &json!({
                "bbox": [11.1, 43.1, 11.9, 43.9],
                "level": "L3",
                "release": "2020-2025"
            }),
            Some("ws-e2e"),
            Some(&ws_root),
            ProxyPolicy::Direct,
            Some(cfg.clone()),
            Some(&key),
            None,
        );
        assert_eq!(discovered["ok"], true);
        assert_eq!(discovered["tile_count"], 1);
        let safe_discovered =
            insar_agent::run::safe_value(&discovered).expect("discovered passes safe_value");
        let tile = &safe_discovered["tiles"][0];
        let qid = tile["query_id"].as_str().expect("query_id preserved");
        let fname = tile["filename"].as_str().expect("filename preserved");
        let sanitized_url = tile["download_url"].as_str();

        // 2. Materialize strictly from sanitized discover output (even when download_url is redacted or stripped).
        let materialized = execute_with_config(
            "egms_materialize",
            &json!({
                "download_url": sanitized_url,
                "query_id": qid,
                "filename": fname,
                "tile_id": tile["id"],
                "level": "L3",
                "release": "2020-2025",
            }),
            Some("ws-e2e"),
            Some(&ws_root),
            ProxyPolicy::Direct,
            Some(cfg),
            Some(&key),
            None,
        );
        assert_eq!(
            materialized["ok"], true,
            "materialize failed: {materialized}"
        );
        assert!(
            materialized.get("saved_path").is_none(),
            "agent output must omit host-absolute saved_path"
        );
        assert_eq!(
            insar_agent::run::safe_value(&materialized).expect("materialized passes safe_value"),
            materialized
        );

        let zip_rel = materialized["relative_path"]
            .as_str()
            .expect("relative_path");
        let sidecar_rel = materialized["sidecar_relative_path"]
            .as_str()
            .expect("sidecar_relative_path");
        assert!(ws_root.join(zip_rel).is_file());
        let sidecar_raw = std::fs::read_to_string(ws_root.join(sidecar_rel)).expect("read sidecar");
        let sidecar: Value = serde_json::from_str(&sidecar_raw).expect("parse sidecar");
        assert_eq!(sidecar["attribution"], EGMS_ATTRIBUTION);
        assert_eq!(
            sidecar["caller_supplied_metadata"]["metadata_verified"],
            false
        );
        assert_eq!(
            sidecar["canonical_download_url"],
            format!("{base_url}/download/{tile_filename}")
        );

        server.join().expect("server thread finished");
        let _ = std::fs::remove_dir_all(&ws_root);
    }
}
