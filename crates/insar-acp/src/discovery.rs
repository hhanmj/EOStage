//! Deterministic local CLI discovery, pure-Rust macOS PATH augmentation,
//! shell-free Windows `.cmd` npm shim resolution, and non-invasive health probe.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::adapters::{builtin_adapters, AcpAdapterId, AcpAdapterSpec};
use crate::client::AcpClient;
use crate::process::AcpProcessSpec;
use crate::protocol::{InitializeResponse, ACP_ERROR_AUTH_REQUIRED};
use crate::{AcpError, AcpResult};

pub const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpHealthStatus {
    Ready,
    AuthRequired,
    MissingAdapter,
    NotInstalled,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredAdapter {
    pub adapter_id: AcpAdapterId,
    pub status: AcpHealthStatus,
    pub executable: Option<PathBuf>,
    pub args: Vec<String>,
    pub detail: Option<String>,
}

/// Pure-Rust deterministic PATH augmentation (no `zsh -lic`; rejects `.`,
/// relative paths, `node_modules/.bin`, and Unix world-writable dirs).
pub fn build_deterministic_search_dirs(
    current_path: Option<&OsStr>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut cands: Vec<PathBuf> = current_path
        .map(|raw| {
            std::env::split_paths(raw)
                .filter(|d| is_safe_dir(d))
                .collect()
        })
        .unwrap_or_default();
    #[cfg(unix)]
    cands.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    if let Some(h) = home {
        cands.extend([
            h.join(".volta/bin"),
            h.join("Library/Application Support/fnm/aliases/default/bin"),
            h.join(".local/share/fnm/aliases/default/bin"),
            h.join(".npm-global/bin"),
            h.join("Library/pnpm"),
            h.join(".local/bin"),
            h.join(".cargo/bin"),
        ]);
        if let Some(nvm) = resolve_nvm_default_bin(h) {
            cands.push(nvm);
        }
    }
    #[cfg(windows)]
    {
        if let Some(a) = std::env::var_os("APPDATA") {
            cands.push(PathBuf::from(a).join("npm"));
        }
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            let lp = PathBuf::from(l);
            cands.extend([lp.join("Volta/bin"), lp.join("fnm_multishells")]);
        }
    }
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for dir in cands {
        if is_safe_dir(&dir) && dir.is_dir() && !is_world_writable(&dir) {
            let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            if seen.insert(key) {
                out.push(dir);
            }
        }
    }
    out
}

fn is_safe_dir(dir: &Path) -> bool {
    if !dir.is_absolute()
        || dir.as_os_str().is_empty()
        || dir
            .components()
            .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return false;
    }
    let parts: Vec<String> = dir
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    !parts
        .windows(2)
        .any(|w| w[0] == "node_modules" && w[1] == ".bin")
}

#[cfg(unix)]
fn is_world_writable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Ok(lmeta) = std::fs::symlink_metadata(path) else {
        return true;
    };
    if !lmeta.file_type().is_symlink() && (lmeta.permissions().mode() & 0o002 != 0) {
        return true;
    }
    if lmeta.file_type().is_symlink()
        && path.parent().is_some_and(|parent| {
            std::fs::metadata(parent)
                .map(|m| m.permissions().mode() & 0o002 != 0)
                .unwrap_or(true)
        })
    {
        return true;
    }
    std::fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o002 != 0)
        .unwrap_or(true)
}

#[cfg(not(unix))]
fn is_world_writable(_path: &Path) -> bool {
    false
}

fn resolve_nvm_default_bin(home: &Path) -> Option<PathBuf> {
    let vdir = home.join(".nvm/versions/node");
    if !vdir.is_dir() {
        return None;
    }
    if let Ok(alias) = std::fs::read_to_string(home.join(".nvm/alias/default")) {
        let v = alias.trim().trim_start_matches('v');
        if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            let cand = vdir.join(format!("v{v}/bin"));
            if cand.is_dir() {
                return Some(cand);
            }
        }
    }
    std::fs::read_dir(&vdir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let s = e.file_name().to_string_lossy().into_owned();
            let mut it = s.strip_prefix('v')?.split('.');
            let ver: (u64, u64, u64) = (
                it.next()?.parse().ok()?,
                it.next()?.parse().ok()?,
                it.next()?.parse().ok()?,
            );
            let bin = e.path().join("bin");
            (it.next().is_none() && bin.is_dir()).then_some((ver, bin))
        })
        .max_by_key(|(v, _)| *v)
        .map(|(_, p)| p)
}

pub fn parse_windows_npm_cmd_shim(shim_path: &Path, content: &str) -> AcpResult<PathBuf> {
    let shim_dir = shim_path
        .parent()
        .ok_or_else(|| AcpError::InvalidExecutable("no parent".into()))?;
    // Parse double-quoted tokens first so spaces inside "%dp0%\node_modules\..." stay intact.
    let mut tokens: Vec<&str> = Vec::new();
    for (idx, segment) in content.split('"').enumerate() {
        if idx % 2 == 1 {
            tokens.push(segment);
        } else {
            tokens.extend(segment.split_whitespace());
        }
    }
    for token in tokens {
        let cleaned = token.trim();
        let lower = cleaned.to_ascii_lowercase();
        let Some(rest) = ["%dp0%\\", "%dp0%/", "%~dp0\\", "%~dp0/"]
            .iter()
            .find_map(|p| lower.strip_prefix(p))
        else {
            continue;
        };
        if !rest.ends_with(".js") && !rest.ends_with(".mjs") {
            continue;
        }
        let rel = &cleaned[cleaned.len() - rest.len()..];
        let segs: Vec<&str> = rel.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
        if segs.is_empty()
            || !segs[0].eq_ignore_ascii_case("node_modules")
            || segs
                .iter()
                .any(|&s| s == ".." || s == "." || s.contains(':'))
        {
            return Err(AcpError::InvalidExecutable(format!(
                "unsafe shim target '{rel}'"
            )));
        }
        return Ok(segs
            .into_iter()
            .fold(shim_dir.to_path_buf(), |p, s| p.join(s)));
    }
    Err(AcpError::InvalidExecutable(
        "no sibling node_modules JS entrypoint".into(),
    ))
}

fn is_cmd_shim(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd"))
}

pub fn resolve_windows_cmd_launch(
    shim_path: &Path,
    adapter_args: &[String],
    search_dirs: &[PathBuf],
) -> AcpResult<(PathBuf, Vec<String>)> {
    let shim_dir = shim_path
        .parent()
        .ok_or_else(|| AcpError::InvalidExecutable("shim has no parent dir".into()))?;
    let raw_entry = parse_windows_npm_cmd_shim(shim_path, &std::fs::read_to_string(shim_path)?)?;
    let canon_nm = std::fs::canonicalize(shim_dir.join("node_modules"))
        .map_err(|e| AcpError::InvalidExecutable(format!("invalid shim node_modules: {e}")))?;
    let canon_entry = std::fs::canonicalize(&raw_entry)
        .map_err(|e| AcpError::InvalidExecutable(format!("invalid shim entrypoint: {e}")))?;
    if !canon_entry.starts_with(&canon_nm) || !canon_entry.is_file() {
        return Err(AcpError::InvalidExecutable(
            "shim entrypoint escapes node_modules or is not a file".into(),
        ));
    }
    if is_world_writable(&canon_entry) {
        return Err(AcpError::InvalidExecutable(
            "shim entrypoint is world-writable".into(),
        ));
    }

    let colocated_node = shim_dir.join("node.exe");
    let node_exe = if colocated_node.is_file() && !is_world_writable(&colocated_node) {
        std::fs::canonicalize(&colocated_node).unwrap_or(colocated_node)
    } else {
        find_binary_in_dirs("node", search_dirs)
            .ok_or_else(|| AcpError::InvalidExecutable("node not found".into()))?
    };

    let entry = canon_entry
        .to_str()
        .ok_or_else(|| AcpError::InvalidExecutable("non-UTF-8 path".into()))?;
    let mut argv = vec![entry.to_owned()];
    argv.extend(adapter_args.iter().cloned());
    Ok((node_exe, argv))
}

pub fn find_binary_in_dirs(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs {
        #[cfg(windows)]
        let names = [
            format!("{name}.exe"),
            format!("{name}.cmd"),
            name.to_owned(),
        ];
        #[cfg(not(windows))]
        let names = [name.to_owned()];
        for n in &names {
            let cand = dir.join(n);
            if cand.is_file() && !is_world_writable(&cand) {
                return Some(std::fs::canonicalize(&cand).unwrap_or(cand));
            }
        }
    }
    None
}

pub fn discover_builtin_adapters(search_dirs: &[PathBuf]) -> Vec<DiscoveredAdapter> {
    builtin_adapters()
        .into_iter()
        .map(|s| discover_one(&s, search_dirs))
        .collect()
}

fn discover_one(spec: &AcpAdapterSpec, dirs: &[PathBuf]) -> DiscoveredAdapter {
    if let Some(exe) = spec
        .binary_names
        .iter()
        .find_map(|b| find_binary_in_dirs(b, dirs))
    {
        let default_args: Vec<String> = spec.default_args.iter().map(|s| (*s).to_owned()).collect();
        if is_cmd_shim(&exe) {
            return match resolve_windows_cmd_launch(&exe, &default_args, dirs) {
                Ok((node_exe, argv)) => DiscoveredAdapter {
                    adapter_id: spec.id,
                    status: AcpHealthStatus::Ready,
                    executable: Some(node_exe),
                    args: argv,
                    detail: None,
                },
                Err(e) => DiscoveredAdapter {
                    adapter_id: spec.id,
                    status: AcpHealthStatus::Error,
                    executable: None,
                    args: Vec::new(),
                    detail: Some(e.to_string()),
                },
            };
        }
        return DiscoveredAdapter {
            adapter_id: spec.id,
            status: AcpHealthStatus::Ready,
            executable: Some(exe),
            args: default_args,
            detail: None,
        };
    }
    let status = if spec
        .fallback_cli_names
        .iter()
        .any(|f| find_binary_in_dirs(f, dirs).is_some())
    {
        AcpHealthStatus::MissingAdapter
    } else {
        AcpHealthStatus::NotInstalled
    };
    DiscoveredAdapter {
        adapter_id: spec.id,
        status,
        executable: None,
        args: Vec::new(),
        detail: Some(spec.install_hint.to_owned()),
    }
}

pub async fn probe_acp_health(
    spec: &AcpProcessSpec,
    probe_timeout: Duration,
) -> (
    AcpHealthStatus,
    Option<InitializeResponse>,
    u64,
    Option<String>,
) {
    let started = Instant::now();
    let (mut client, _u, _i) = match AcpClient::spawn(spec) {
        Ok(t) => t,
        Err(e) => {
            return (
                AcpHealthStatus::Error,
                None,
                started.elapsed().as_millis() as u64,
                Some(e.to_string()),
            )
        }
    };
    let init = client
        .initialize_with_timeout(env!("CARGO_PKG_VERSION"), probe_timeout)
        .await;
    let stderr = client.stderr_snapshot();
    let _ = client.shutdown().await;
    let ms = started.elapsed().as_millis() as u64;
    let is_auth = |t: &str| {
        let l = t.to_ascii_lowercase();
        l.contains("auth_required")
            || l.contains("authentication required")
            || l.contains("not authenticated")
            || l.contains("login required")
            || l.contains("sign in")
            || l.contains("unauthorized")
    };
    match init {
        Ok(resp) => (AcpHealthStatus::Ready, Some(resp), ms, None),
        Err(AcpError::Rpc {
            code: ACP_ERROR_AUTH_REQUIRED,
            message,
            ..
        }) => (AcpHealthStatus::AuthRequired, None, ms, Some(message)),
        Err(AcpError::Rpc { message, .. }) if is_auth(&message) => {
            (AcpHealthStatus::AuthRequired, None, ms, Some(message))
        }
        Err(e) if is_auth(&stderr) => {
            (AcpHealthStatus::AuthRequired, None, ms, Some(e.to_string()))
        }
        Err(e) => (AcpHealthStatus::Error, None, ms, Some(e.to_string())),
    }
}

/// Probes an adapter using `spec.default_args`, automatically retrying with
/// `spec.legacy_args` (e.g. Gemini CLI `--experimental-acp`) if primary fails
/// with an error such as an unsupported flag or immediate transport close.
pub async fn probe_adapter_with_fallback(
    adapter_spec: &AcpAdapterSpec,
    executable: &Path,
    search_dirs: &[PathBuf],
    probe_timeout: Duration,
) -> (
    AcpHealthStatus,
    Option<InitializeResponse>,
    u64,
    Option<String>,
    Vec<String>,
) {
    let build_spec = |raw_args: &[&str]| -> AcpResult<(AcpProcessSpec, Vec<String>)> {
        let args: Vec<String> = raw_args.iter().map(|s| (*s).to_owned()).collect();
        let (program, final_args) = if is_cmd_shim(executable) {
            resolve_windows_cmd_launch(executable, &args, search_dirs)?
        } else {
            (executable.to_path_buf(), args)
        };
        let mut proc_spec = AcpProcessSpec::new(program, final_args.clone());
        proc_spec.path_override = join_search_dirs_as_path(search_dirs);
        Ok((proc_spec, final_args))
    };

    let (primary_spec, primary_args) = match build_spec(adapter_spec.default_args) {
        Ok(pair) => pair,
        Err(e) => {
            return (
                AcpHealthStatus::Error,
                None,
                0,
                Some(e.to_string()),
                Vec::new(),
            )
        }
    };
    let (status, resp, ms, detail) = probe_acp_health(&primary_spec, probe_timeout).await;
    if status != AcpHealthStatus::Error || adapter_spec.legacy_args.is_empty() {
        return (status, resp, ms, detail, primary_args);
    }

    if let Ok((legacy_spec, legacy_args)) = build_spec(adapter_spec.legacy_args) {
        let (l_status, l_resp, l_ms, l_detail) =
            probe_acp_health(&legacy_spec, probe_timeout).await;
        if matches!(
            l_status,
            AcpHealthStatus::Ready | AcpHealthStatus::AuthRequired
        ) {
            return (
                l_status,
                l_resp,
                ms.saturating_add(l_ms),
                l_detail,
                legacy_args,
            );
        }
    }

    (status, resp, ms, detail, primary_args)
}

pub fn join_search_dirs_as_path(dirs: &[PathBuf]) -> Option<OsString> {
    std::env::join_paths(dirs).ok()
}
