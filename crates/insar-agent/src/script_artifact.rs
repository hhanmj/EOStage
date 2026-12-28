//! Unified executable script artifact contract, parameter injection, and bounded diff.

use std::{
    collections::HashMap,
    path::{Component, Path},
};

use crate::{
    compute_target::DataUri,
    geo_compute::{reject_remote_or_vsi_arg, GeoComputeStatus},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_LOCAL_PYTHON_SCRIPT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CLOUD_GEE_SCRIPT_BYTES: usize = 64 * 1024;
pub const MAX_DIFF_CELLS: usize = 1_000_000;
pub const MAX_DIFF_LINES_PER_SIDE: usize = 2_000;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPolicy {
    #[default]
    Deny,
    AllowLocalhost,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeeScriptLanguage {
    #[default]
    Python,
    Javascript,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScriptComputeTarget {
    LocalPythonGeoCompute {
        #[serde(default)]
        env_name: String,
        #[serde(default)]
        network_policy: NetworkPolicy,
    },
    CloudGee {
        #[serde(default)]
        language: GeeScriptLanguage,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
        #[serde(default)]
        bbox: [f64; 4],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale_m: Option<f64>,
    },
    CloudOpeneo {
        #[serde(default)]
        backend_url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        collection_id: Option<String>,
    },
}

impl<'de> Deserialize<'de> for ScriptComputeTarget {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct LocalPythonGeoComputeHelper {
            #[serde(default)]
            env_name: String,
            #[serde(default)]
            network_policy: NetworkPolicy,
        }

        #[derive(Deserialize)]
        struct CloudGeeHelper {
            #[serde(default)]
            language: GeeScriptLanguage,
            #[serde(default)]
            project_id: Option<String>,
            #[serde(default)]
            bbox: [f64; 4],
            #[serde(default)]
            scale_m: Option<f64>,
        }

        #[derive(Deserialize)]
        struct CloudOpeneoHelper {
            #[serde(default)]
            backend_url: String,
            #[serde(default)]
            collection_id: Option<String>,
        }

        const VARIANTS: &[&str] = &["local_python_geo_compute", "cloud_gee", "cloud_openeo"];

        let value = Value::deserialize(deserializer)?;
        let Some(obj) = value.as_object() else {
            return Err(serde::de::Error::custom(
                "expected map for ScriptComputeTarget",
            ));
        };
        let Some(kind_val) = obj.get("kind") else {
            return Err(serde::de::Error::missing_field("kind"));
        };
        let Some(kind) = kind_val.as_str() else {
            return Err(serde::de::Error::custom(
                "invalid type for ScriptComputeTarget.kind, expected string",
            ));
        };
        match kind {
            "local_python_geo_compute" => {
                let h: LocalPythonGeoComputeHelper =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                Ok(Self::LocalPythonGeoCompute {
                    env_name: h.env_name,
                    network_policy: h.network_policy,
                })
            }
            "cloud_gee" => {
                let h: CloudGeeHelper =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                Ok(Self::CloudGee {
                    language: h.language,
                    project_id: h.project_id,
                    bbox: h.bbox,
                    scale_m: h.scale_m,
                })
            }
            "cloud_openeo" => {
                let h: CloudOpeneoHelper =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                Ok(Self::CloudOpeneo {
                    backend_url: h.backend_url,
                    collection_id: h.collection_id,
                })
            }
            other => Err(serde::de::Error::unknown_variant(other, VARIANTS)),
        }
    }
}

impl Default for ScriptComputeTarget {
    fn default() -> Self {
        Self::LocalPythonGeoCompute {
            env_name: String::new(),
            network_policy: NetworkPolicy::Deny,
        }
    }
}

impl ScriptComputeTarget {
    pub fn source_kind(&self) -> &'static str {
        match self {
            Self::LocalPythonGeoCompute { .. } => "geo_compute",
            Self::CloudGee { .. } => "gee_cloud",
            Self::CloudOpeneo { .. } => "openeo_cloud",
        }
    }

    pub fn max_script_bytes(&self) -> usize {
        match self {
            Self::LocalPythonGeoCompute { .. } => MAX_LOCAL_PYTHON_SCRIPT_BYTES,
            Self::CloudGee { .. } | Self::CloudOpeneo { .. } => MAX_CLOUD_GEE_SCRIPT_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterValueType {
    Number,
    Integer,
    String,
    Boolean,
    Bbox,
    DateRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterBindMode {
    InlineConst,
    CliArg,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptParameterBinding {
    pub key: String,
    pub label: String,
    pub value_type: ParameterValueType,
    pub value: Value,
    pub default_value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    pub bind_mode: ParameterBindMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptInputMount {
    pub mount_name: String,
    pub data_uri: String,
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedLayerBinding {
    pub layer_key: String,
    pub rel_path_or_role: String,
    pub expected_kind: String,
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScriptOutputZoneW {
    pub workspace_id: String,
    pub output_rel_dir: String,
    pub expected_layers: Vec<ExpectedLayerBinding>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExecutableScriptArtifact {
    pub schema_version: u32,
    pub script_id: String,
    pub title: String,
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_event_seq: Option<u64>,
    pub target: ScriptComputeTarget,
    pub script_rel_path: String,
    pub current_version: u32,
    pub parameters: Vec<ScriptParameterBinding>,
    pub zone_r_inputs: Vec<ScriptInputMount>,
    pub zone_w_output: ScriptOutputZoneW,
    pub timeout_sec: u64,
    pub created_at_utc: String,
    pub updated_at_utc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<GeoComputeStatus>,
}

impl Default for ExecutableScriptArtifact {
    fn default() -> Self {
        Self {
            schema_version: 1,
            script_id: String::new(),
            title: String::new(),
            session_id: String::new(),
            origin_event_seq: None,
            target: ScriptComputeTarget::default(),
            script_rel_path: String::new(),
            current_version: 0,
            parameters: Vec::new(),
            zone_r_inputs: Vec::new(),
            zone_w_output: ScriptOutputZoneW::default(),
            timeout_sec: 180,
            created_at_utc: String::new(),
            updated_at_utc: String::new(),
            last_run_id: None,
            last_run_status: None,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptRevisionSource {
    AgentGenerated,
    #[default]
    UserEdited,
    AgentFix,
    Rollback,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptRevisionDiffSummary {
    pub added_lines: usize,
    pub removed_lines: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScriptRevisionSnapshot {
    pub version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_version: Option<u32>,
    pub source: ScriptRevisionSource,
    pub script_sha256: String,
    pub byte_len: u64,
    pub line_count: usize,
    pub parameters_snapshot: Vec<ScriptParameterBinding>,
    pub created_at_utc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_status: Option<GeoComputeStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff_summary: Option<ScriptRevisionDiffSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeRunnerLineageMeta {
    pub script_id: String,
    pub script_version: u32,
    pub compute_target: ScriptComputeTarget,
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter_overrides_sha256: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_line: Option<usize>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineDiffHunk {
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LineDiffResult {
    pub hunks: Vec<LineDiffHunk>,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncation_reason: Option<String>,
}

pub fn validate_script_id(id: &str) -> Result<(), String> {
    let b = id.as_bytes();
    let ok = !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'));
    ok.then_some(()).ok_or_else(|| "invalid script_id".into())
}

pub fn validate_param_key(key: &str) -> Result<(), String> {
    let b = key.as_bytes();
    let ok = !b.is_empty()
        && b.len() <= 48
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_');
    ok.then_some(())
        .ok_or_else(|| format!("invalid param '{key}'"))
}

pub fn validate_input_mount(m: &ScriptInputMount) -> Result<(), String> {
    if !m.read_only || m.mount_name.trim().is_empty() {
        return Err("mount must be read_only with non-empty mount_name".into());
    }
    DataUri::parse(&m.data_uri)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn validate_rel_path_components(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err("relative path must be 1..=512 bytes".into());
    }
    if trimmed.chars().any(char::is_control)
        || trimmed.contains('\\')
        || trimmed.starts_with('/')
        || trimmed.contains(':')
    {
        return Err("relative path contains forbidden characters".into());
    }
    let mut parts = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| "relative path must be valid UTF-8".to_owned())?;
                if s.is_empty() || s.starts_with('.') || s == ".eostage" || s == ".git" {
                    return Err("relative path contains forbidden hidden segment".into());
                }
                parts.push(s.to_owned());
            }
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err("relative path must not contain traversal or root components".into());
            }
        }
    }
    if parts.is_empty() {
        return Err("relative path is empty".into());
    }
    Ok(parts)
}

pub fn validate_script_rel_path_for_target(
    rel_path: &str,
    target: &ScriptComputeTarget,
) -> Result<String, String> {
    let parts = validate_rel_path_components(rel_path)?;
    match target {
        ScriptComputeTarget::CloudGee { language, .. } => {
            if parts.len() < 3 || parts[0] != "scripts" || parts[1] != "gee" {
                return Err("cloud_gee script_rel_path must reside inside scripts/gee/".into());
            }
            let expected_ext = match language {
                GeeScriptLanguage::Python => ".py",
                GeeScriptLanguage::Javascript => ".js",
            };
            if !parts[parts.len() - 1].ends_with(expected_ext) {
                return Err(format!(
                    "cloud_gee script_rel_path must end with {expected_ext}"
                ));
            }
        }
        ScriptComputeTarget::LocalPythonGeoCompute { .. }
        | ScriptComputeTarget::CloudOpeneo { .. } => {
            if parts.len() < 2 || !matches!(parts[0].as_str(), "scripts" | "scratch") {
                return Err("script_rel_path must reside inside scripts/ or scratch/".into());
            }
            if !parts[parts.len() - 1].ends_with(".py") {
                return Err("script_rel_path must target a .py file".into());
            }
        }
    }
    Ok(parts.join("/"))
}

pub fn validate_output_rel_dir(rel_dir: &str, script_id: &str) -> Result<String, String> {
    let parts = validate_rel_path_components(rel_dir)?;
    let in_scratch = parts[0] == "scratch";
    let in_code_runs = parts.len() >= 3
        && parts[0] == "outputs"
        && parts[1] == "code_runs"
        && parts[2] == script_id;
    if !in_scratch && !in_code_runs {
        return Err(
            "output_rel_dir must reside inside outputs/code_runs/<script_id> or scratch/".into(),
        );
    }
    Ok(parts.join("/"))
}

pub fn validate_script_artifact(a: &ExecutableScriptArtifact) -> Result<(), String> {
    validate_script_id(&a.script_id)?;
    if a.title.trim().is_empty() || a.zone_w_output.workspace_id.trim().is_empty() {
        return Err("artifact title and zone_w_output.workspace_id are required".into());
    }
    validate_script_rel_path_for_target(&a.script_rel_path, &a.target)?;
    validate_output_rel_dir(&a.zone_w_output.output_rel_dir, &a.script_id)?;
    a.parameters
        .iter()
        .try_for_each(|p| validate_param_key(&p.key))?;
    a.zone_r_inputs.iter().try_for_each(validate_input_mount)
}

fn param_lit(b: &ScriptParameterBinding) -> Result<String, String> {
    let v = &b.value;
    let e = || format!("invalid '{}'", b.key);
    let fin = |x: &Value| {
        x.as_f64()
            .filter(|n| n.is_finite())
            .map(|n| n.to_string())
            .ok_or_else(e)
    };
    match b.value_type {
        ParameterValueType::Number => fin(v),
        ParameterValueType::Integer => v.as_i64().map(|i| i.to_string()).ok_or_else(e),
        ParameterValueType::Boolean => v
            .as_bool()
            .map(|x| if x { "True" } else { "False" }.into())
            .ok_or_else(e),
        ParameterValueType::String => {
            serde_json::to_string(v.as_str().filter(|s| !s.contains('\0')).ok_or_else(e)?)
                .map_err(|x| x.to_string())
        }
        ParameterValueType::Bbox => {
            let a = v.as_array().filter(|a| a.len() == 4).ok_or_else(e)?;
            Ok(format!(
                "[{}]",
                a.iter().map(fin).collect::<Result<Vec<_>, _>>()?.join(", ")
            ))
        }
        ParameterValueType::DateRange => {
            let a = v.as_array().filter(|a| a.len() == 2).ok_or_else(e)?;
            let mut dates = Vec::with_capacity(2);
            for item in a {
                let s = item
                    .as_str()
                    .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
                    .ok_or_else(e)?;
                dates.push(serde_json::to_string(s).map_err(|x| x.to_string())?);
            }
            Ok(format!("[{}]", dates.join(", ")))
        }
    }
}

pub fn build_cli_args(bindings: &[ScriptParameterBinding]) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    for b in bindings {
        validate_param_key(&b.key)?;
        if b.bind_mode != ParameterBindMode::CliArg {
            continue;
        }
        let e = || format!("invalid cli_arg '{}'", b.key);
        let raw_val = match b.value_type {
            ParameterValueType::Number => b
                .value
                .as_f64()
                .filter(|n| n.is_finite())
                .map(|n| n.to_string())
                .ok_or_else(e)?,
            ParameterValueType::Integer => b.value.as_i64().map(|i| i.to_string()).ok_or_else(e)?,
            ParameterValueType::Boolean => b
                .value
                .as_bool()
                .map(|x| if x { "true" } else { "false" }.to_owned())
                .ok_or_else(e)?,
            ParameterValueType::String => b
                .value
                .as_str()
                .filter(|s| !s.chars().any(char::is_control))
                .map(str::to_owned)
                .ok_or_else(e)?,
            ParameterValueType::Bbox => {
                let arr = b.value.as_array().filter(|a| a.len() == 4).ok_or_else(e)?;
                let nums = arr
                    .iter()
                    .map(|x| {
                        x.as_f64()
                            .filter(|n| n.is_finite())
                            .map(|n| n.to_string())
                            .ok_or_else(e)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                nums.join(",")
            }
            ParameterValueType::DateRange => {
                let arr = b.value.as_array().filter(|a| a.len() == 2).ok_or_else(e)?;
                let mut dates = Vec::with_capacity(2);
                for item in arr {
                    let s = item
                        .as_str()
                        .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
                        .ok_or_else(e)?;
                    dates.push(s.to_owned());
                }
                dates.join(",")
            }
        };
        let arg = format!("--{}={}", b.key, raw_val);
        reject_remote_or_vsi_arg(&arg).map_err(|err| err.to_string())?;
        args.push(arg);
    }
    Ok(args)
}

/// Scans a single Python source line, updating `in_triple` state for triple-quoted strings,
/// and returns the byte index of the first `#` comment outside any string literal.
fn find_code_comment_byte(line: &str, in_triple: &mut Option<char>) -> Option<usize> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut in_single: Option<u8> = None;

    while i < len {
        if let Some(tq) = *in_triple {
            let tb = tq as u8;
            if bytes[i] == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if i + 2 < len && bytes[i] == tb && bytes[i + 1] == tb && bytes[i + 2] == tb {
                *in_triple = None;
                i += 3;
                continue;
            }
            i += 1;
            continue;
        }
        if let Some(sq) = in_single {
            if bytes[i] == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if bytes[i] == sq {
                in_single = None;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'#' => return Some(i),
            b'\'' | b'"' => {
                let q = bytes[i];
                if i + 2 < len && bytes[i + 1] == q && bytes[i + 2] == q {
                    *in_triple = Some(q as char);
                    i += 3;
                } else {
                    in_single = Some(q);
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    None
}

fn parse_param_directive(comment: &str) -> Option<(&str, &str)> {
    let after_hash = comment.strip_prefix('#')?.trim_start_matches([' ', '\t']);
    let after_tag = after_hash.strip_prefix("@param")?;
    if !after_tag.starts_with([' ', '\t']) {
        return None;
    }
    let rest = after_tag.trim_start_matches([' ', '\t']);
    let key_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    (key_len > 0).then(|| (&rest[..key_len], &rest[key_len..]))
}

fn parse_python_string_literal(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() < 2 {
        return None;
    }
    if s.starts_with('"') && s.ends_with('"') {
        return serde_json::from_str::<String>(s).ok();
    }
    if s.starts_with('\'') && s.ends_with('\'') {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next()? {
                    '\'' => out.push('\''),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '0' => out.push('\0'),
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            } else if ch == '\'' {
                return None;
            } else {
                out.push(ch);
            }
        }
        return Some(out);
    }
    None
}

fn split_python_list_items(raw: &str) -> Option<Vec<&str>> {
    let s = raw.trim();
    let inner = s
        .strip_prefix('[')
        .and_then(|x| x.strip_suffix(']'))
        .or_else(|| s.strip_prefix('(').and_then(|x| x.strip_suffix(')')))?;
    let mut items = Vec::new();
    let mut in_quote: Option<u8> = None;
    let mut escaped = false;
    let mut start = 0usize;
    let bytes = inner.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
                continue;
            }
            if b == b'\\' {
                escaped = true;
            } else if b == q {
                in_quote = None;
            }
            continue;
        }
        match b {
            b'\'' | b'"' => in_quote = Some(b),
            b',' => {
                items.push(inner[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    if in_quote.is_some() {
        return None;
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        items.push(tail);
    }
    Some(items)
}

fn floats_close(a: f64, b: f64) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-12_f64.max(a.abs().max(b.abs()) * 1e-12)
}

pub fn rhs_semantically_equals_param(existing_rhs: &str, param: &ScriptParameterBinding) -> bool {
    let existing = existing_rhs.trim();
    match param.value_type {
        ParameterValueType::Integer => {
            let Some(target) = param.value.as_i64() else {
                return false;
            };
            if existing.parse::<i64>().ok() == Some(target) {
                return true;
            }
            existing
                .parse::<f64>()
                .ok()
                .is_some_and(|f| f.is_finite() && f.fract() == 0.0 && f == target as f64)
        }
        ParameterValueType::Number => {
            let Some(target) = param.value.as_f64().filter(|n| n.is_finite()) else {
                return false;
            };
            existing
                .parse::<f64>()
                .ok()
                .is_some_and(|f| floats_close(f, target))
        }
        ParameterValueType::Boolean => match param.value.as_bool() {
            Some(true) => existing == "True",
            Some(false) => existing == "False",
            None => false,
        },
        ParameterValueType::String => {
            let Some(target) = param.value.as_str() else {
                return false;
            };
            parse_python_string_literal(existing).as_deref() == Some(target)
        }
        ParameterValueType::Bbox => {
            let Some(arr) = param.value.as_array().filter(|a| a.len() == 4) else {
                return false;
            };
            let Some(items) = split_python_list_items(existing).filter(|v| v.len() == 4) else {
                return false;
            };
            arr.iter().zip(items.iter()).all(|(tv, raw_item)| {
                let (Some(tf), Ok(ef)) = (
                    tv.as_f64().filter(|n| n.is_finite()),
                    raw_item.parse::<f64>(),
                ) else {
                    return false;
                };
                floats_close(ef, tf)
            })
        }
        ParameterValueType::DateRange => {
            let Some(arr) = param.value.as_array().filter(|a| a.len() == 2) else {
                return false;
            };
            let Some(items) = split_python_list_items(existing).filter(|v| v.len() == 2) else {
                return false;
            };
            arr.iter().zip(items.iter()).all(|(tv, raw_item)| {
                let Some(ts) = tv.as_str() else {
                    return false;
                };
                parse_python_string_literal(raw_item).as_deref() == Some(ts)
            })
        }
    }
}

pub fn inject_script_parameters(
    src: &str,
    bindings: &[ScriptParameterBinding],
) -> Result<String, String> {
    if src.contains('\0') {
        return Err("NUL forbidden".into());
    }
    let mut inline: HashMap<&str, (&ScriptParameterBinding, String)> = HashMap::new();
    for b in bindings {
        validate_param_key(&b.key)?;
        if b.bind_mode == ParameterBindMode::InlineConst {
            let lit = param_lit(b)?;
            if lit.contains(['\n', '\r']) {
                return Err("newline forbidden".into());
            }
            inline.insert(b.key.as_str(), (b, lit));
        }
    }
    if inline.is_empty() {
        return Ok(src.into());
    }

    let mut out: Vec<String> = Vec::new();
    let mut in_triple: Option<char> = None;
    // Tracks standalone `# @param KEY` declarations awaiting their first matching assignment.
    let mut pending: HashMap<&str, (&ScriptParameterBinding, &str, usize)> = HashMap::new();

    for line in src.lines() {
        let was_in_triple = in_triple.is_some();
        let comment_idx = find_code_comment_byte(line, &mut in_triple);
        if was_in_triple {
            out.push(line.into());
            continue;
        }
        let ind_len = line.len() - line.trim_start_matches([' ', '\t']).len();
        let (ind, tr) = line.split_at(ind_len);

        if let Some(ci) = comment_idx {
            let code_before = &line[ind_len..ci];
            let comment = &line[ci..];
            if let Some((tk, after_key)) = parse_param_directive(comment) {
                if let Some((binding, lit)) = inline.get(tk) {
                    if code_before.trim().is_empty() {
                        pending.insert(tk, (*binding, lit.as_str(), ind_len));
                        if let Some(eq_rest) = after_key.trim_start().strip_prefix('=') {
                            if rhs_semantically_equals_param(eq_rest, binding) {
                                out.push(line.into());
                            } else {
                                out.push(format!("{ind}# @param {tk} = {lit}"));
                            }
                        } else {
                            out.push(line.into());
                        }
                        continue;
                    } else if let Some((lhs, rhs)) = code_before.split_once('=') {
                        if !rhs.starts_with('=') && lhs.trim() == tk {
                            pending.remove(tk);
                            if rhs_semantically_equals_param(rhs, binding) {
                                out.push(line.into());
                            } else {
                                let trailing_ws_len = rhs.len() - rhs.trim_end().len();
                                let trailing_ws = &rhs[rhs.len() - trailing_ws_len..];
                                out.push(format!("{ind}{tk} = {lit}{trailing_ws}{comment}"));
                            }
                            continue;
                        }
                    }
                }
            }
        }

        if !pending.is_empty() && !tr.is_empty() {
            let code_part = match comment_idx {
                Some(ci) => &line[ind_len..ci],
                None => tr,
            };
            let suffix = match comment_idx {
                Some(ci) => &line[ci..],
                None => "",
            };
            if let Some((lhs, rhs)) = code_part.split_once('=') {
                let lhs_key = lhs.trim();
                if !rhs.starts_with('=') {
                    let should_match = pending
                        .get(lhs_key)
                        .is_some_and(|(_, _, decl_ind)| ind_len == 0 || ind_len == *decl_ind);
                    if should_match {
                        if let Some((binding, plit, _)) = pending.remove(lhs_key) {
                            if rhs_semantically_equals_param(rhs, binding) {
                                out.push(line.into());
                            } else {
                                let trailing_ws_len = rhs.len() - rhs.trim_end().len();
                                let trailing_ws = &rhs[rhs.len() - trailing_ws_len..];
                                out.push(format!("{ind}{lhs_key} = {plit}{trailing_ws}{suffix}"));
                            }
                            continue;
                        }
                    }
                }
            }
        }

        out.push(line.into());
    }

    if src.ends_with('\n') {
        out.push(String::new());
    }
    Ok(out.join("\n"))
}

pub fn compute_line_diff(old_text: &str, new_text: &str) -> LineDiffResult {
    let (ol, nl): (Vec<&str>, Vec<&str>) = (old_text.lines().collect(), new_text.lines().collect());
    let (n, m) = (ol.len(), nl.len());
    if n > MAX_DIFF_LINES_PER_SIDE
        || m > MAX_DIFF_LINES_PER_SIDE
        || n.saturating_mul(m) > MAX_DIFF_CELLS
    {
        return LineDiffResult {
            truncated: true,
            truncation_reason: Some(format!("diff limit ({n}x{m})")),
            ..Default::default()
        };
    }
    let c = m + 1;
    let mut dp = vec![0u32; (n + 1) * c];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * c + j] = if ol[i] == nl[j] {
                dp[(i + 1) * c + j + 1] + 1
            } else {
                dp[(i + 1) * c + j].max(dp[i * c + j + 1])
            };
        }
    }
    let (mut ops, mut i, mut j, mut added_lines, mut removed_lines) =
        (Vec::with_capacity(n + m), 0, 0, 0, 0);
    while i < n || j < m {
        let (kind, old_line, new_line, text) = if i < n && j < m && ol[i] == nl[j] {
            i += 1;
            j += 1;
            (DiffLineKind::Context, Some(i), Some(j), ol[i - 1])
        } else if j == m || (i < n && dp[(i + 1) * c + j] >= dp[i * c + j + 1]) {
            i += 1;
            removed_lines += 1;
            (DiffLineKind::Removed, Some(i), None, ol[i - 1])
        } else {
            j += 1;
            added_lines += 1;
            (DiffLineKind::Added, None, Some(j), nl[j - 1])
        };
        ops.push(DiffLine {
            kind,
            old_line,
            new_line,
            text: text.into(),
        });
    }
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, _) in ops
        .iter()
        .enumerate()
        .filter(|(_, l)| l.kind != DiffLineKind::Context)
    {
        let (s, e) = (idx.saturating_sub(3), (idx + 4).min(ops.len()));
        if let Some(last) = ranges.last_mut().filter(|r| s <= r.1) {
            last.1 = e;
        } else {
            ranges.push((s, e));
        }
    }
    let hunks = ranges
        .into_iter()
        .map(|(s, e)| {
            let lines = ops[s..e].to_vec();
            LineDiffHunk {
                old_start: lines.iter().find_map(|l| l.old_line).unwrap_or(1),
                old_count: lines.iter().filter(|l| l.old_line.is_some()).count(),
                new_start: lines.iter().find_map(|l| l.new_line).unwrap_or(1),
                new_count: lines.iter().filter(|l| l.new_line.is_some()).count(),
                lines,
            }
        })
        .collect();
    LineDiffResult {
        hunks,
        added_lines,
        removed_lines,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_params_mounts_paths_injection_cli_args_and_diff() {
        assert!(
            validate_param_key("CLOUD_MAX_PCT").is_ok()
                && validate_param_key("9bad").is_err()
                && validate_param_key("a-b").is_err()
        );
        let mut m: ScriptInputMount = serde_json::from_value(
            json!({"mount_name":"dem","data_uri":"local:///tmp/dem.tif","read_only":false}),
        )
        .unwrap();
        assert!(validate_input_mount(&m).is_err());
        m.read_only = true;
        assert!(validate_input_mount(&m).is_ok());

        let local_t = ScriptComputeTarget::default();
        let gee_t = ScriptComputeTarget::CloudGee {
            language: GeeScriptLanguage::Python,
            project_id: None,
            bbox: [117.0, 31.0, 118.0, 32.0],
            scale_m: Some(10.0),
        };
        assert!(validate_script_rel_path_for_target("scripts/ndvi.py", &local_t).is_ok());
        assert!(validate_script_rel_path_for_target("scripts/gee/s2.py", &gee_t).is_ok());
        assert!(validate_script_rel_path_for_target("scripts/s2.py", &gee_t).is_err());
        assert!(validate_script_rel_path_for_target("scripts/../evil.py", &local_t).is_err());
        assert!(validate_script_rel_path_for_target("C:\\temp\\a.py", &local_t).is_err());
        assert!(validate_output_rel_dir("outputs/code_runs/ndvi", "ndvi").is_ok());
        assert!(validate_output_rel_dir("outputs/code_runs/other", "ndvi").is_err());
        assert!(validate_output_rel_dir("scratch/run1", "ndvi").is_ok());
        assert!(validate_output_rel_dir(".eostage/bad", "ndvi").is_err());

        // Quote-aware single-line & two-line injection + bbox/date_range + whitespace preservation
        let b: Vec<ScriptParameterBinding> = serde_json::from_value(json!([
            {"key":"R","label":"R","value_type":"string","value":"a\"\nimport os","default_value":"d","bind_mode":"inline_const"},
            {"key":"C","label":"C","value_type":"integer","value":15,"default_value":20,"bind_mode":"inline_const"},
            {"key":"AOI","label":"AOI","value_type":"bbox","value":[117.1,31.2,117.3,31.4],"default_value":[0,0,1,1],"bind_mode":"inline_const"},
            {"key":"DATES","label":"Dates","value_type":"date_range","value":["2025-01-01","2025-06-30"],"default_value":["2024-01-01","2024-12-31"],"bind_mode":"inline_const"},
            {"key":"OUT_SCALE","label":"Scale","value_type":"integer","value":30,"default_value":10,"bind_mode":"cli_arg"}
        ]))
        .unwrap();
        let src = "\
# @param R = \"old\"
R = \"old\"
C = 20  # @param C
MSG = \"keep # @param C inside string\"
DOC = \"\"\"
C = 99  # @param C
\"\"\"
AOI = [0, 0, 1, 1] # @param AOI
DATES = [\"2024-01-01\", \"2024-12-31\"]  # @param DATES
";
        let out = inject_script_parameters(src, &b).unwrap();
        assert!(out.contains(r#"# @param R = "a\"\nimport os""#));
        assert!(out.contains(r#"R = "a\"\nimport os""#));
        assert!(out.contains("C = 15  # @param C"));
        assert!(out.contains("MSG = \"keep # @param C inside string\""));
        assert!(out.contains("C = 99  # @param C"));
        assert!(out.contains("AOI = [117.1, 31.2, 117.3, 31.4] # @param AOI"));
        assert!(out.contains(r#"DATES = ["2025-01-01", "2025-06-30"]  # @param DATES"#));
        // Idempotent when already matching (preserves exact bytes for approval_id SHA-256)
        assert_eq!(inject_script_parameters(&out, &b).unwrap(), out);

        // CLI args + VSI/URL rejection
        let cli = build_cli_args(&b).unwrap();
        assert_eq!(cli, vec!["--OUT_SCALE=30".to_owned()]);
        let bad_cli: Vec<ScriptParameterBinding> = serde_json::from_value(json!([
            {"key":"URL","label":"U","value_type":"string","value":"/vsicurl/https://evil.test/a.tif","default_value":"x","bind_mode":"cli_arg"}
        ]))
        .unwrap();
        assert!(build_cli_args(&bad_cli).is_err());

        // Multi-param header block + import between header and assignments
        let multi_b: Vec<ScriptParameterBinding> = serde_json::from_value(json!([
            {"key":"CLOUD_MAX","label":"Cloud","value_type":"integer","value":15,"default_value":20,"bind_mode":"inline_const"},
            {"key":"SCALE_M","label":"Scale","value_type":"number","value":30,"default_value":10,"bind_mode":"inline_const"}
        ]))
        .unwrap();
        let multi_src = "# @param CLOUD_MAX = 20\n# @param SCALE_M = 10\nimport ee\nCLOUD_MAX = 20\nSCALE_M = 10\n";
        let multi_out = inject_script_parameters(multi_src, &multi_b).unwrap();
        assert!(multi_out.contains("# @param CLOUD_MAX = 15\n"));
        assert!(multi_out.contains("# @param SCALE_M = 30\n"));
        assert!(multi_out.contains("import ee\nCLOUD_MAX = 15\nSCALE_M = 30\n"));

        // Semantic equivalence preserves exact bytes (0 diff / identical SHA-256 for GEE approval_id)
        let eq_b: Vec<ScriptParameterBinding> = serde_json::from_value(json!([
            {"key":"DATES","label":"Dates","value_type":"date_range","value":["2025-01-01","2025-06-30"],"default_value":["2025-01-01","2025-06-30"],"bind_mode":"inline_const"},
            {"key":"SENSOR","label":"Sensor","value_type":"string","value":"S2_SR","default_value":"S2_SR","bind_mode":"inline_const"},
            {"key":"SCALE","label":"Scale","value_type":"number","value":10,"default_value":10,"bind_mode":"inline_const"},
            {"key":"AOI","label":"AOI","value_type":"bbox","value":[117.1,31.2,117.3,31.4],"default_value":[117.1,31.2,117.3,31.4],"bind_mode":"inline_const"},
            {"key":"MASK","label":"Mask","value_type":"boolean","value":true,"default_value":true,"bind_mode":"inline_const"}
        ]))
        .unwrap();
        let eq_src = "DATES = [\"2025-01-01\",\"2025-06-30\"]  # @param DATES\nSENSOR = 'S2_SR'  # @param SENSOR\nSCALE = 10.0  # @param SCALE\nAOI = [117.1,31.2,117.3,31.4]  # @param AOI\nMASK = True  # @param MASK\n";
        assert_eq!(inject_script_parameters(eq_src, &eq_b).unwrap(), eq_src);

        let d = compute_line_diff("a\nb\nc\n", "a\nb2\nc\nd\n");
        assert!(!d.truncated && d.added_lines == 2 && d.removed_lines == 1 && d.hunks.len() == 1);
        assert!(compute_line_diff(&"x\n".repeat(MAX_DIFF_LINES_PER_SIDE + 5), "y\n").truncated);
    }

    #[test]
    fn round_trips_all_script_compute_target_variants_under_arbitrary_precision() {
        let variants = [
            ScriptComputeTarget::LocalPythonGeoCompute {
                env_name: "geopy".into(),
                network_policy: NetworkPolicy::Deny,
            },
            ScriptComputeTarget::CloudGee {
                language: GeeScriptLanguage::Python,
                project_id: Some("demo-project".into()),
                bbox: [116.25, 39.75, 116.75, 40.25],
                scale_m: Some(30.0),
            },
            ScriptComputeTarget::CloudOpeneo {
                backend_url: "https://openeo.example.org".into(),
                collection_id: Some("SENTINEL2_L2A".into()),
            },
        ];
        for target in variants {
            let encoded = serde_json::to_string(&target).unwrap();
            let decoded: ScriptComputeTarget = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, target);
        }
        assert!(serde_json::from_str::<ScriptComputeTarget>("{}").is_err());
        assert!(serde_json::from_str::<ScriptComputeTarget>(r#"{"kind":"unknown"}"#).is_err());
    }
}
