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
use crate::protocol::InitializeResponse;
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
    for token in content.split(|c: char| c.is_whitespace() || c == '"') {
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

pub fn resolve_windows_cmd_launch(
    shim_path: &Path,
    adapter_args: &[String],
    search_dirs: &[PathBuf],
) -> AcpResult<(PathBuf, Vec<String>)> {
    let entry_js = parse_windows_npm_cmd_shim(shim_path, &std::fs::read_to_string(shim_path)?)?;
    let node_exe = find_binary_in_dirs("node", search_dirs)
        .ok_or_else(|| AcpError::InvalidExecutable("node not found".into()))?;
    let entry = entry_js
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
        return DiscoveredAdapter {
            adapter_id: spec.id,
            status: AcpHealthStatus::Ready,
            executable: Some(exe),
            args: spec.default_args.iter().map(|s| (*s).to_owned()).collect(),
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
            || l.contains("not authenticated")
            || l.contains("login required")
            || l.contains("unauthorized")
    };
    match init {
        Ok(resp) => (AcpHealthStatus::Ready, Some(resp), ms, None),
        Err(AcpError::Rpc { message, .. }) if is_auth(&message) => {
            (AcpHealthStatus::AuthRequired, None, ms, Some(message))
        }
        Err(e) if is_auth(&stderr) => {
            (AcpHealthStatus::AuthRequired, None, ms, Some(e.to_string()))
        }
        Err(e) => (AcpHealthStatus::Error, None, ms, Some(e.to_string())),
    }
}

pub fn join_search_dirs_as_path(dirs: &[PathBuf]) -> Option<OsString> {
    std::env::join_paths(dirs).ok()
}
