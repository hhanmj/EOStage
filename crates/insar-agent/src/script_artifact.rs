//! Unified executable script artifact contract, parameter injection, and bounded diff.

use crate::compute_target::DataUri;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_LOCAL_PYTHON_SCRIPT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CLOUD_GEE_SCRIPT_BYTES: usize = 64 * 1024;
pub const MAX_DIFF_CELLS: usize = 1_000_000;
pub const MAX_DIFF_LINES_PER_SIDE: usize = 2_000;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptComputeTarget {
    #[default]
    LocalPythonGeoCompute,
    CloudGee,
    CloudOpeneo,
}

impl ScriptComputeTarget {
    pub fn source_kind(self) -> &'static str {
        match self {
            Self::LocalPythonGeoCompute => "geo_compute",
            Self::CloudGee => "gee_cloud",
            Self::CloudOpeneo => "openeo_cloud",
        }
    }
    pub fn max_script_bytes(self) -> usize {
        if self == Self::LocalPythonGeoCompute {
            MAX_LOCAL_PYTHON_SCRIPT_BYTES
        } else {
            MAX_CLOUD_GEE_SCRIPT_BYTES
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeeScriptLanguage {
    Python,
    Javascript,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterValueType {
    Number,
    Integer,
    String,
    Boolean,
    DateIso,
    BboxWgs84,
    Enum,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterBindMode {
    InlineParamComment,
    CliArg,
    EnvVar,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptParameterBinding {
    pub key: String,
    pub label: String,
    pub value_type: ParameterValueType,
    pub default_value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_value: Option<Value>,
    pub bind_mode: ParameterBindMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptInputMount {
    pub alias: String,
    pub uri: String,
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScriptOutputZoneW {
    pub workspace_id: String,
    pub relative_output_dir: String,
    pub expected_outputs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedLayerBinding {
    pub layer_name: String,
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_rel_path: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExecutableScriptArtifact {
    pub script_id: String,
    pub workspace_id: String,
    pub title: String,
    pub compute_target: ScriptComputeTarget,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<GeeScriptLanguage>,
    pub script_rel_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_name: Option<String>,
    pub parameters: Vec<ScriptParameterBinding>,
    pub input_mounts: Vec<ScriptInputMount>,
    pub output_zone_w: ScriptOutputZoneW,
    pub expected_layers: Vec<ExpectedLayerBinding>,
    pub current_version: u32,
    pub current_sha256: String,
    pub created_at_utc: String,
    pub updated_at_utc: String,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScriptRevisionSnapshot {
    pub script_id: String,
    pub version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_version: Option<u32>,
    pub sha256: String,
    pub size_bytes: u64,
    pub line_count: usize,
    pub created_at_utc: String,
    pub created_by: String,
    pub change_summary: String,
    pub parameters: Vec<ScriptParameterBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    if !m.read_only || m.alias.trim().is_empty() {
        return Err("mount must be read_only".into());
    }
    DataUri::parse(&m.uri)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn validate_script_artifact(a: &ExecutableScriptArtifact) -> Result<(), String> {
    validate_script_id(&a.script_id)?;
    let ok_rel = |p: &str| {
        let p = p.trim();
        !p.is_empty()
            && !p.starts_with(['/', '\\'])
            && !p.contains('\0')
            && !p.split(['/', '\\']).any(|s| s == "..")
    };
    let out = a.output_zone_w.relative_output_dir.trim();
    if a.workspace_id.trim().is_empty()
        || a.title.trim().is_empty()
        || !ok_rel(&a.script_rel_path)
        || (!out.is_empty() && !ok_rel(out))
    {
        return Err("invalid artifact".into());
    }
    a.parameters
        .iter()
        .try_for_each(|p| validate_param_key(&p.key))?;
    a.input_mounts.iter().try_for_each(validate_input_mount)
}

fn param_lit(b: &ScriptParameterBinding) -> Result<String, String> {
    let v = b.current_value.as_ref().unwrap_or(&b.default_value);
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
        ParameterValueType::String | ParameterValueType::DateIso | ParameterValueType::Enum => {
            serde_json::to_string(v.as_str().filter(|s| !s.contains('\0')).ok_or_else(e)?)
                .map_err(|x| x.to_string())
        }
        ParameterValueType::BboxWgs84 => {
            let a = v.as_array().filter(|a| a.len() == 4).ok_or_else(e)?;
            Ok(format!(
                "[{}]",
                a.iter().map(fin).collect::<Result<Vec<_>, _>>()?.join(", ")
            ))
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
    let mut inline = Vec::new();
    for b in bindings {
        validate_param_key(&b.key)?;
        if b.bind_mode == ParameterBindMode::InlineParamComment {
            let lit = param_lit(b)?;
            if lit.contains(['\n', '\r']) {
                return Err("newline forbidden".into());
            }
            inline.push((b.key.as_str(), lit));
        }
    }
    if inline.is_empty() {
        return Ok(src.into());
    }
    let mut out: Vec<String> = src
        .lines()
        .map(|line| {
            let (ind, tr) = line.split_at(line.len() - line.trim_start_matches([' ', '\t']).len());
            if let Some(r) = tr.strip_prefix("# @param ").map(str::trim_start) {
                if let Some((k, l)) = inline.iter().find(|(k, _)| {
                    r.strip_prefix(k)
                        .is_some_and(|a| a.trim_start().starts_with('='))
                }) {
                    return format!("{ind}# @param {k} = {l}");
                }
            } else if let Some((lhs, rhs)) = tr.split_once("# @param ") {
                let tk = rhs.split_whitespace().next().unwrap_or("");
                if lhs.split('=').next().map(str::trim) == Some(tk) {
                    if let Some((_, l)) = inline.iter().find(|(k, _)| *k == tk) {
                        return format!("{ind}{tk} = {l}  # @param {tk}");
                    }
                }
            }
            line.into()
        })
        .collect();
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
    fn validates_params_mounts_injection_and_diff() {
        assert!(
            validate_param_key("CLOUD_MAX_PCT").is_ok()
                && validate_param_key("9bad").is_err()
                && validate_param_key("a-b").is_err()
        );
        let mut m: ScriptInputMount = serde_json::from_value(
            json!({"alias":"dem","uri":"local:///tmp/dem.tif","read_only":false}),
        )
        .unwrap();
        assert!(validate_input_mount(&m).is_err());
        m.read_only = true;
        assert!(validate_input_mount(&m).is_ok());
        let b: Vec<ScriptParameterBinding> = serde_json::from_value(json!([{"key":"R","label":"R","value_type":"string","default_value":"d","current_value":"a\"\nimport os","bind_mode":"inline_param_comment"},{"key":"C","label":"C","value_type":"integer","default_value":20,"current_value":15,"bind_mode":"inline_param_comment"}])).unwrap();
        let out =
            inject_script_parameters("# @param R = \"old\"\nC = 20  # @param C\n", &b).unwrap();
        assert!(
            out.lines().count() == 2
                && out.contains("C = 15  # @param C")
                && out.contains(r#"# @param R = "a\"\nimport os""#)
        );
        let d = compute_line_diff("a\nb\nc\n", "a\nb2\nc\nd\n");
        assert!(!d.truncated && d.added_lines == 2 && d.removed_lines == 1 && d.hunks.len() == 1);
        assert!(compute_line_diff(&"x\n".repeat(MAX_DIFF_LINES_PER_SIDE + 5), "y\n").truncated);
    }
}
