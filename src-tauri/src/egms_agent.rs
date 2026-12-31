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
    EgmsSwath,
};
use serde_json::{json, Value};

use crate::egms_commands::{
    build_egms_search_request, download_egms_tile_core, sanitize_egms_zip_filename,
    search_egms_tiles_core, EgmsDownloadTileRequest, EgmsSearchTilesRequest, ZipLimits,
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
            "Confirm-gated (propose_plan required): download a verified official Copernicus CLMS EGMS burst/tile ZIP into <workspace_root>/downloads/egms/ with zip-bomb/symlink checks, SHA-256 digest, and mandatory Copernicus attribution .meta.json sidecar.",
            json!({
                "download_url": s_prop("Verified official EGMS Archive API download URL under https://egms.land.copernicus.eu/insar-api/archive/download/."),
                "filename": s_prop("Safe target .zip filename (no directories, traversal, or control characters)."),
                "tile_id": s_prop("Optional EGMS burst or 100 km tile identifier for provenance sidecar."),
                "level": {
                    "type": "string",
                    "enum": ["L2a", "L2b", "L3"],
                    "description": "Optional EGMS product level for provenance sidecar."
                },
                "release": {
                    "type": "string",
                    "enum": ["2020-2025", "2020-2024", "2019-2023", "2018-2022", "2015-2021"],
                    "description": "Optional EGMS release generation for provenance sidecar."
                },
                "query_id": s_prop("Optional short-lived EGMS query handle for provenance sidecar."),
                "workspace_id": s_prop("Optional target workspace ID.")
            }),
            &["download_url", "filename"],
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
    let _ = build_egms_search_request(&req)
        .map_err(|err| err_val(tool_id, &err.code, err.context.unwrap_or(err.message_key)))?;
    Ok(req)
}

fn parse_materialize_request(
    input: &Value,
    tool_id: &str,
    allow_loopback_http: bool,
) -> Result<EgmsDownloadTileRequest, Value> {
    let clean = strip_internal_keys(input);
    let download_url = clean
        .get("download_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            err_val(
                tool_id,
                "TOOL_ARGS_INVALID",
                "missing required `download_url`",
            )
        })?;
    let parsed_url = reqwest::Url::parse(download_url).map_err(|err| {
        err_val(
            tool_id,
            "EGMS_BLOCKED_URL",
            format!("invalid download_url: {err}"),
        )
    })?;
    if !allow_loopback_http {
        let host = parsed_url
            .host_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if parsed_url.scheme() != "https"
            || host != insar_provider::egms::EGMS_API_HOST
            || !parsed_url
                .path()
                .starts_with("/insar-api/archive/download/")
            || parsed_url.path().contains("..")
            || parsed_url.path().contains('\\')
            || parsed_url.path().contains('%')
            || parsed_url.fragment().is_some()
            || !parsed_url.username().is_empty()
            || parsed_url.password().is_some()
        {
            return Err(err_val(
                tool_id,
                "EGMS_BLOCKED_URL",
                "download_url must target https://egms.land.copernicus.eu/insar-api/archive/download/",
            ));
        }
    }

    let filename = clean
        .get("filename")
        .and_then(Value::as_str)
        .ok_or_else(|| err_val(tool_id, "TOOL_ARGS_INVALID", "missing required `filename`"))?;
    let clean_filename = sanitize_egms_zip_filename(filename)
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
        download_url: download_url.to_owned(),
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
        query_id: clean
            .get("query_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    })
}

pub fn validate_input(tool_id: &str, input: &Value) -> Option<Value> {
    if !is_egms_tool(tool_id) {
        return None;
    }
    match tool_id {
        "egms_discover" => parse_discover_request(input, tool_id).err(),
        "egms_materialize" => parse_materialize_request(input, tool_id, false).err(),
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
    )
}

pub(crate) fn execute_with_config(
    tool_id: &str,
    input: &Value,
    workspace_id: Option<&str>,
    workspace_root: Option<&Path>,
    proxy_policy: ProxyPolicy,
    config: Option<EgmsClientConfig>,
    explicit_key: Option<&ClmsServiceKey>,
) -> Value {
    let allow_loopback = config.as_ref().is_some_and(|c| c.allow_loopback_http);
    let raw = match tool_id {
        "egms_discover" => {
            let req = match parse_discover_request(input, tool_id) {
                Ok(r) => r,
                Err(e) => return e,
            };
            match search_egms_tiles_core(&req, proxy_policy, config, explicit_key) {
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
            let req = match parse_materialize_request(input, tool_id, allow_loopback) {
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
                Ok(res) => json!({
                    "ok": true,
                    "tool_id": tool_id,
                    "workspace_id": res.workspace_id,
                    "saved_path": res.saved_path,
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
    use insar_provider::egms::COMMUNITY_MIRROR_PROVENANCE;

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
    fn egms_discover_community_preview_passes_safe_value() {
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
        );
        // Either returns community preview hints (no cred) or official search error (if host had cred).
        assert_eq!(
            insar_agent::run::safe_value(&out).expect("egms_discover passes safe_value"),
            out
        );
        if out["credential_status"] == "none" {
            assert_eq!(out["ok"], true);
            assert_eq!(out["provenance"], COMMUNITY_MIRROR_PROVENANCE);
            assert_eq!(out["community_preview_hints"][0]["country_code"], "IT");
        }
    }
}
