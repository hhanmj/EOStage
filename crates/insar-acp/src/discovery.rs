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
use crate::{strip_verbatim_prefix, AcpError, AcpResult};

pub const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONDA_ENV_TXT_BYTES: u64 = 128 * 1024;
const MAX_CONDA_PREFIXES: usize = 32;
const MAX_CONDA_SUB_ENVS_PER_ROOT: usize = 16;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shim_path: Option<PathBuf>,
    pub detail: Option<String>,
}

impl DiscoveredAdapter {
    /// Returns the original `.cmd` shim path when discovered via a Windows npm
    /// shim, or otherwise the resolved executable path.
    pub fn probe_target(&self) -> Option<&Path> {
        self.shim_path.as_deref().or(self.executable.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterProbeResult {
    pub status: AcpHealthStatus,
    pub initialize_response: Option<InitializeResponse>,
    pub latency_ms: u64,
    pub detail: Option<String>,
    /// Resolved `(program, args)` launch pair (e.g. `(node.exe, [entry_js, ...winning_args])`
    /// for Windows `.cmd` shims, or `(executable, winning_args)` for direct binaries).
    pub launch: Option<(PathBuf, Vec<String>)>,
}

/// Pure-Rust deterministic PATH augmentation (no `zsh -lic`; rejects `.`,
/// relative paths, `node_modules/.bin`, and Unix world-writable dirs).
pub fn build_deterministic_search_dirs(
    current_path: Option<&OsStr>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let appdata = std::env::var_os("APPDATA");
    let local_appdata = std::env::var_os("LOCALAPPDATA");
    let program_files = std::env::var_os("ProgramFiles");
    let candidates = collect_search_dir_candidates(
        current_path,
        home,
        appdata.as_deref(),
        local_appdata.as_deref(),
        program_files.as_deref(),
        cfg!(unix),
        cfg!(windows),
    );
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for dir in candidates {
        if is_safe_dir(&dir) && dir.is_dir() && !is_world_writable(&dir) {
            let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            if seen.insert(key) {
                out.push(dir);
            }
        }
    }
    out
}

/// Pure candidate generator for cross-platform PATH probing (unit-testable on any OS).
pub fn collect_search_dir_candidates(
    current_path: Option<&OsStr>,
    home: Option<&Path>,
    appdata: Option<&OsStr>,
    local_appdata: Option<&OsStr>,
    program_files: Option<&OsStr>,
    include_unix_defaults: bool,
    include_windows_defaults: bool,
) -> Vec<PathBuf> {
    let mut cands: Vec<PathBuf> = current_path
        .map(|raw| {
            std::env::split_paths(raw)
                .filter(|d| is_safe_dir(d))
                .collect()
        })
        .unwrap_or_default();
    if include_unix_defaults {
        cands.extend([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ]);
    }
    if let Some(h) = home {
        cands.extend([
            h.join(".volta/bin"),
            h.join("Library/Application Support/fnm/aliases/default/bin"),
            h.join(".local/share/fnm/aliases/default/bin"),
            h.join(".npm-global/bin"),
            h.join("Library/pnpm"),
            h.join(".local/share/pnpm"),
            h.join(".local/bin"),
            h.join(".cargo/bin"),
        ]);
        if include_windows_defaults {
            // On Windows, `npm install -g --prefix <USERPROFILE>\.npm-global`
            // writes shims directly to the prefix root rather than `bin/`.
            cands.push(h.join(".npm-global"));
        }
        if let Some(nvm_default) = resolve_nvm_default_bin(h) {
            cands.push(nvm_default);
        }
        cands.extend(resolve_all_nvm_bins(h));
    }
    if include_windows_defaults {
        if let Some(a) = appdata {
            cands.push(PathBuf::from(a).join("npm"));
        }
        if let Some(l) = local_appdata {
            let lp = PathBuf::from(l);
            cands.extend([
                lp.join("Programs"),
                lp.join("Programs").join("nodejs"),
                lp.join("Volta").join("bin"),
                lp.join("fnm_multishells"),
            ]);
        }
        if let Some(pf) = program_files {
            cands.push(PathBuf::from(pf).join("nodejs"));
        }
    }
    let conda_prefix = std::env::var_os("CONDA_PREFIX").filter(|v| !v.is_empty());
    let mamba_root_prefix = std::env::var_os("MAMBA_ROOT_PREFIX").filter(|v| !v.is_empty());
    cands.extend(collect_conda_search_dirs(
        home,
        local_appdata,
        conda_prefix.as_deref(),
        mamba_root_prefix.as_deref(),
        include_unix_defaults,
        include_windows_defaults,
    ));
    cands
}

fn push_conda_prefix(prefixes: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>, p: PathBuf) -> bool {
    if prefixes.len() >= MAX_CONDA_PREFIXES {
        return false;
    }
    if is_safe_dir(&p) && seen.insert(p.clone()) {
        prefixes.push(p);
    }
    prefixes.len() < MAX_CONDA_PREFIXES
}

/// Deterministic, bounded Conda / Mamba / Miniforge / Miniconda / Anaconda binary
/// directory collector (pure-Rust, no shell activation; rejects symlinks on
/// `~/.conda/environments.txt` and enforces `is_safe_dir` + prefix caps).
pub fn collect_conda_search_dirs(
    home: Option<&Path>,
    local_appdata: Option<&OsStr>,
    conda_prefix: Option<&OsStr>,
    mamba_root_prefix: Option<&OsStr>,
    include_unix_defaults: bool,
    include_windows_defaults: bool,
) -> Vec<PathBuf> {
    let mut prefixes: Vec<PathBuf> = Vec::new();
    let mut seen_prefixes: HashSet<PathBuf> = HashSet::new();

    // 1. Active / explicit Conda or Mamba environment variables.
    if let Some(cp) = conda_prefix.filter(|v| !v.is_empty()) {
        push_conda_prefix(&mut prefixes, &mut seen_prefixes, PathBuf::from(cp));
    }
    let mut standard_roots: Vec<PathBuf> = Vec::new();
    if let Some(mr) = mamba_root_prefix.filter(|v| !v.is_empty()) {
        let root = PathBuf::from(mr);
        push_conda_prefix(&mut prefixes, &mut seen_prefixes, root.clone());
        standard_roots.push(root);
    }

    // 2. `~/.conda/environments.txt` (non-symlink, bounded read).
    if let Some(h) = home {
        let env_txt = h.join(".conda").join("environments.txt");
        if let Ok(meta) = std::fs::symlink_metadata(&env_txt) {
            if !meta.file_type().is_symlink()
                && meta.is_file()
                && meta.len() <= MAX_CONDA_ENV_TXT_BYTES
            {
                if let Ok(file) = std::fs::File::open(&env_txt) {
                    use std::io::Read as _;
                    let mut raw = Vec::new();
                    if file
                        .take(MAX_CONDA_ENV_TXT_BYTES + 1)
                        .read_to_end(&mut raw)
                        .is_ok()
                        && raw.len() as u64 <= MAX_CONDA_ENV_TXT_BYTES
                    {
                        if let Ok(contents) = String::from_utf8(raw) {
                            for line in contents.lines() {
                                if prefixes.len() >= MAX_CONDA_PREFIXES {
                                    break;
                                }
                                let trimmed = line.trim();
                                if trimmed.is_empty() || trimmed.starts_with('#') {
                                    continue;
                                }
                                if !push_conda_prefix(
                                    &mut prefixes,
                                    &mut seen_prefixes,
                                    PathBuf::from(trimmed),
                                ) {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        for rel in ["miniforge3", "mambaforge", "miniconda3", "anaconda3"] {
            standard_roots.push(h.join(rel));
        }
    }

    // 3. Standard platform Conda install roots.
    if include_unix_defaults {
        for abs in [
            "/opt/homebrew/Caskroom/miniforge/base",
            "/opt/homebrew/Caskroom/miniconda/base",
            "/opt/miniforge3",
            "/opt/miniconda3",
            "/opt/anaconda3",
        ] {
            standard_roots.push(PathBuf::from(abs));
        }
    }
    if include_windows_defaults {
        if let Some(l) = local_appdata.filter(|v| !v.is_empty()) {
            let base = PathBuf::from(l);
            for rel in ["miniforge3", "mambaforge", "miniconda3", "anaconda3"] {
                standard_roots.push(base.join(rel));
            }
        }
    }

    for root in standard_roots {
        if prefixes.len() >= MAX_CONDA_PREFIXES {
            break;
        }
        if !is_safe_dir(&root) {
            continue;
        }
        push_conda_prefix(&mut prefixes, &mut seen_prefixes, root.clone());
        let envs_dir = root.join("envs");
        let envs_is_real_dir = std::fs::symlink_metadata(&envs_dir)
            .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir());
        if envs_is_real_dir {
            if let Ok(entries) = std::fs::read_dir(&envs_dir) {
                let mut sub_paths: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        is_safe_dir(p)
                            && std::fs::symlink_metadata(p)
                                .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
                    })
                    .collect();
                sub_paths.sort();
                for sub in sub_paths.into_iter().take(MAX_CONDA_SUB_ENVS_PER_ROOT) {
                    if !push_conda_prefix(&mut prefixes, &mut seen_prefixes, sub) {
                        break;
                    }
                }
            }
        }
    }

    let mut dirs = Vec::new();
    for prefix in prefixes {
        if include_unix_defaults {
            dirs.push(prefix.join("bin"));
        }
        if include_windows_defaults {
            dirs.push(prefix.clone());
            dirs.push(prefix.join("Scripts"));
            dirs.push(prefix.join("Library").join("bin"));
        }
    }
    dirs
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
pub(crate) fn is_world_writable(path: &Path) -> bool {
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
pub(crate) fn is_world_writable(_path: &Path) -> bool {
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
    resolve_all_nvm_bins(home).into_iter().next()
}

fn resolve_all_nvm_bins(home: &Path) -> Vec<PathBuf> {
    let vdir = home.join(".nvm/versions/node");
    if !vdir.is_dir() {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&vdir) else {
        return Vec::new();
    };
    let mut versions: Vec<((u64, u64, u64), PathBuf)> = entries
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
        .collect();
    versions.sort_by_key(|b| std::cmp::Reverse(b.0));
    versions.into_iter().map(|(_, p)| p).collect()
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
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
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
    let canon_nm = strip_verbatim_prefix(
        &std::fs::canonicalize(shim_dir.join("node_modules"))
            .map_err(|e| AcpError::InvalidExecutable(format!("invalid shim node_modules: {e}")))?,
    );
    let canon_entry = strip_verbatim_prefix(
        &std::fs::canonicalize(&raw_entry)
            .map_err(|e| AcpError::InvalidExecutable(format!("invalid shim entrypoint: {e}")))?,
    );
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
        std::fs::canonicalize(&colocated_node)
            .map(|p| strip_verbatim_prefix(&p))
            .unwrap_or(colocated_node)
    } else {
        find_node_binary(search_dirs)
            .ok_or_else(|| AcpError::InvalidExecutable("node not found".into()))?
    };

    let entry = canon_entry
        .to_str()
        .ok_or_else(|| AcpError::InvalidExecutable("non-UTF-8 path".into()))?;
    let mut argv = vec![entry.to_owned()];
    argv.extend(adapter_args.iter().cloned());
    Ok((node_exe, argv))
}

/// Returns ordered executable candidate filenames for a binary lookup.
pub fn binary_candidate_names(name: &str, is_windows: bool) -> Vec<String> {
    if is_windows {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".exe") || lower.ends_with(".cmd") || lower.ends_with(".bat") {
            vec![name.to_owned()]
        } else {
            // Omit bare extensionless names on Windows so POSIX shell shims
            // without `.exe`/`.cmd` never shadow real executables or fail with
            // CreateProcessW os error 193.
            vec![format!("{name}.exe"), format!("{name}.cmd")]
        }
    } else {
        vec![name.to_owned()]
    }
}

fn is_executable_bit_set(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

fn is_valid_executable_candidate(cand: &Path) -> bool {
    let Ok(canon) = std::fs::canonicalize(cand) else {
        return false;
    };
    let Ok(meta) = std::fs::metadata(&canon) else {
        return false;
    };
    meta.is_file() && !is_world_writable(cand) && is_executable_bit_set(&meta)
}

fn find_binary_in_dirs_for_os(name: &str, dirs: &[PathBuf], is_windows: bool) -> Option<PathBuf> {
    let names = binary_candidate_names(name, is_windows);
    for dir in dirs {
        for n in &names {
            let cand = dir.join(n);
            if is_valid_executable_candidate(&cand) {
                // Preserve the clean directory entry path (not canonical target)
                // so multi-call symlinks like Volta `~/.volta/bin/npm -> volta-shim`
                // keep their expected `argv[0]`.
                return Some(strip_verbatim_prefix(&cand));
            }
        }
    }
    None
}

pub fn find_binary_in_dirs(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    find_binary_in_dirs_for_os(name, dirs, cfg!(windows))
}

/// Locates the `npm` executable (`npm.cmd`/`npm.exe` on Windows) across `dirs`.
pub fn find_npm_binary(dirs: &[PathBuf]) -> Option<PathBuf> {
    find_binary_in_dirs("npm", dirs)
}

/// Returns the platform lookup filename for `node`: strictly `"node.exe"` on
/// Windows so `.cmd` batch shims are never passed to `Command::new`.
pub fn node_binary_lookup_name(is_windows: bool) -> &'static str {
    if is_windows {
        "node.exe"
    } else {
        "node"
    }
}

/// Locates the `node` executable (`node.exe` only on Windows, excluding `node.cmd`
/// batch shims) across `dirs`.
pub fn find_node_binary(dirs: &[PathBuf]) -> Option<PathBuf> {
    find_binary_in_dirs(node_binary_lookup_name(cfg!(windows)), dirs)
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
                    shim_path: Some(exe),
                    detail: None,
                },
                Err(e) => DiscoveredAdapter {
                    adapter_id: spec.id,
                    status: AcpHealthStatus::Error,
                    executable: None,
                    args: Vec::new(),
                    shim_path: Some(exe),
                    detail: Some(e.to_string()),
                },
            };
        }
        return DiscoveredAdapter {
            adapter_id: spec.id,
            status: AcpHealthStatus::Ready,
            executable: Some(exe),
            args: default_args,
            shim_path: None,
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
        shim_path: None,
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

fn prefix_args_before_default(args: &[String], default_args: &[&str]) -> usize {
    if default_args.is_empty() {
        return args.len();
    }
    if args.len() >= default_args.len() {
        let split = args.len() - default_args.len();
        if args[split..]
            .iter()
            .zip(default_args.iter())
            .all(|(a, b)| a == b)
        {
            return split;
        }
    }
    args.len()
}

async fn probe_with_prefix(
    adapter_spec: &AcpAdapterSpec,
    program: &Path,
    prefix_args: &[String],
    search_dirs: &[PathBuf],
    probe_timeout: Duration,
) -> AdapterProbeResult {
    let build_spec = |raw_args: &[&str]| -> (AcpProcessSpec, Vec<String>) {
        let mut final_args = Vec::with_capacity(prefix_args.len() + raw_args.len());
        final_args.extend(prefix_args.iter().cloned());
        final_args.extend(raw_args.iter().map(|s| (*s).to_owned()));
        let mut proc_spec = AcpProcessSpec::new(program.to_path_buf(), final_args.clone());
        proc_spec.path_override = join_search_dirs_as_path(search_dirs);
        (proc_spec, final_args)
    };

    let (primary_spec, primary_args) = build_spec(adapter_spec.default_args);
    let (status, resp, ms, detail) = probe_acp_health(&primary_spec, probe_timeout).await;
    if status != AcpHealthStatus::Error || adapter_spec.legacy_args.is_empty() {
        return AdapterProbeResult {
            status,
            initialize_response: resp,
            latency_ms: ms,
            detail,
            launch: Some((program.to_path_buf(), primary_args)),
        };
    }

    let (legacy_spec, legacy_args) = build_spec(adapter_spec.legacy_args);
    let (l_status, l_resp, l_ms, l_detail) = probe_acp_health(&legacy_spec, probe_timeout).await;
    if matches!(
        l_status,
        AcpHealthStatus::Ready | AcpHealthStatus::AuthRequired
    ) {
        return AdapterProbeResult {
            status: l_status,
            initialize_response: l_resp,
            latency_ms: ms.saturating_add(l_ms),
            detail: l_detail,
            launch: Some((program.to_path_buf(), legacy_args)),
        };
    }

    AdapterProbeResult {
        status,
        initialize_response: resp,
        latency_ms: ms,
        detail,
        launch: Some((program.to_path_buf(), primary_args)),
    }
}

/// Probes an adapter using `spec.default_args`, automatically retrying with
/// `spec.legacy_args` (e.g. Gemini CLI `--experimental-acp`) if primary fails
/// with an error such as an unsupported flag or immediate transport close.
///
/// When `executable` is a Windows `.cmd` npm shim, resolves `(node.exe, [entry_js])`
/// once and preserves both `program` and `entry_js` across primary and legacy probes,
/// returning the winning `(program, final_args)` launch tuple.
pub async fn probe_adapter_with_fallback(
    adapter_spec: &AcpAdapterSpec,
    executable: &Path,
    search_dirs: &[PathBuf],
    probe_timeout: Duration,
) -> AdapterProbeResult {
    let (program, prefix_args) = if is_cmd_shim(executable) {
        match resolve_windows_cmd_launch(executable, &[], search_dirs) {
            Ok(pair) => pair,
            Err(e) => {
                return AdapterProbeResult {
                    status: AcpHealthStatus::Error,
                    initialize_response: None,
                    latency_ms: 0,
                    detail: Some(e.to_string()),
                    launch: None,
                };
            }
        }
    } else {
        (executable.to_path_buf(), Vec::new())
    };
    probe_with_prefix(
        adapter_spec,
        &program,
        &prefix_args,
        search_dirs,
        probe_timeout,
    )
    .await
}

/// Probes a [`DiscoveredAdapter`] while preserving Windows `.cmd` shim resolution
/// (or any pre-resolved prefix args such as `entry_js`) across `default_args` and
/// `legacy_args` fallback.
pub async fn probe_discovered_adapter(
    adapter_spec: &AcpAdapterSpec,
    discovered: &DiscoveredAdapter,
    search_dirs: &[PathBuf],
    probe_timeout: Duration,
) -> AdapterProbeResult {
    if let Some(shim) = discovered.shim_path.as_deref() {
        return probe_adapter_with_fallback(adapter_spec, shim, search_dirs, probe_timeout).await;
    }
    let Some(exe) = discovered.executable.as_deref() else {
        return AdapterProbeResult {
            status: discovered.status,
            initialize_response: None,
            latency_ms: 0,
            detail: discovered.detail.clone(),
            launch: None,
        };
    };
    let prefix_len = prefix_args_before_default(&discovered.args, adapter_spec.default_args);
    probe_with_prefix(
        adapter_spec,
        exe,
        &discovered.args[..prefix_len],
        search_dirs,
        probe_timeout,
    )
    .await
}

pub fn join_search_dirs_as_path(dirs: &[PathBuf]) -> Option<OsString> {
    std::env::join_paths(dirs).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_candidate_names_prioritize_exe_then_cmd_on_windows() {
        assert_eq!(
            binary_candidate_names("gemini", true),
            vec!["gemini.exe", "gemini.cmd"]
        );
        assert_eq!(
            binary_candidate_names("npm", true),
            vec!["npm.exe", "npm.cmd"]
        );
        assert_eq!(
            binary_candidate_names("claude-agent-acp.cmd", true),
            vec!["claude-agent-acp.cmd"]
        );
        assert_eq!(binary_candidate_names("gemini", false), vec!["gemini"]);
        assert_eq!(
            binary_candidate_names("node", true),
            vec!["node.exe", "node.cmd"]
        );
        // Windows node lookup strictly requires node.exe (never node.cmd batch shims).
        assert_eq!(node_binary_lookup_name(true), "node.exe");
        assert_eq!(node_binary_lookup_name(false), "node");
        assert_eq!(
            binary_candidate_names(node_binary_lookup_name(true), true),
            vec!["node.exe"]
        );
    }

    #[test]
    fn windows_node_lookup_ignores_node_cmd_and_requires_node_exe() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let shim_only_dir = tmp.path().join("shim-only");
        let exe_dir = tmp.path().join("real-node");
        std::fs::create_dir_all(&shim_only_dir).unwrap();
        std::fs::create_dir_all(&exe_dir).unwrap();

        let node_cmd = shim_only_dir.join("node.cmd");
        std::fs::write(&node_cmd, "@echo off\r\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&node_cmd, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        // Must NOT match node.cmd when probing for Windows node runtime.
        assert!(find_binary_in_dirs_for_os(
            node_binary_lookup_name(true),
            std::slice::from_ref(&shim_only_dir),
            true
        )
        .is_none());

        let node_exe = exe_dir.join("node.exe");
        std::fs::write(&node_exe, "MZ-mock").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&node_exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let found = find_binary_in_dirs_for_os(
            node_binary_lookup_name(true),
            &[shim_only_dir, exe_dir],
            true,
        )
        .expect("must resolve real node.exe");
        assert_eq!(found, strip_verbatim_prefix(&node_exe));
    }

    #[test]
    fn conda_search_dirs_enforces_prefix_and_sub_env_caps_and_skips_symlinks() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path();

        let mf_envs = home.join("miniforge3/envs");
        std::fs::create_dir_all(&mf_envs).unwrap();
        // Non-directory files inside envs/ must not consume sub-env cap.
        std::fs::write(mf_envs.join("000-not-a-dir.txt"), "ignored").unwrap();
        for i in 0..(MAX_CONDA_SUB_ENVS_PER_ROOT + 8) {
            std::fs::create_dir_all(mf_envs.join(format!("env_{i:02}"))).unwrap();
        }

        // Symlinked ~/.conda/environments.txt must be ignored.
        #[cfg(unix)]
        {
            let conda_dir = home.join(".conda");
            std::fs::create_dir_all(&conda_dir).unwrap();
            let real_txt = home.join("real_envs.txt");
            let sneaky_env = home.join("sneaky-symlink-env");
            std::fs::create_dir_all(&sneaky_env).unwrap();
            std::fs::write(&real_txt, format!("{}\n", sneaky_env.display())).unwrap();
            std::os::unix::fs::symlink(&real_txt, conda_dir.join("environments.txt")).unwrap();
        }

        let unix_dirs = collect_conda_search_dirs(Some(home), None, None, None, true, false);
        assert!(unix_dirs.len() <= MAX_CONDA_PREFIXES);
        assert!(unix_dirs.contains(&mf_envs.join("env_00/bin")));
        assert!(unix_dirs
            .contains(&mf_envs.join(format!("env_{:02}/bin", MAX_CONDA_SUB_ENVS_PER_ROOT - 1))));
        assert!(!unix_dirs
            .contains(&mf_envs.join(format!("env_{:02}/bin", MAX_CONDA_SUB_ENVS_PER_ROOT + 5))));
        assert!(!unix_dirs.contains(&home.join("sneaky-symlink-env/bin")));
    }

    #[cfg(unix)]
    #[test]
    fn conda_prefixes_discover_node_npm_and_adapters_with_minimal_gui_path() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path();

        // 1. Standard ~/miniforge3/bin with node + npm + gemini CLI
        let mf_bin = home.join("miniforge3/bin");
        std::fs::create_dir_all(&mf_bin).unwrap();
        for bin in ["node", "npm", "gemini"] {
            let p = mf_bin.join(bin);
            std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        // 2. Custom Conda env registered in ~/.conda/environments.txt
        let custom_env = home.join("custom-envs/eo-acp");
        let custom_bin = custom_env.join("bin");
        std::fs::create_dir_all(&custom_bin).unwrap();
        let codex_acp = custom_bin.join("codex-acp");
        std::fs::write(&codex_acp, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&codex_acp, std::fs::Permissions::from_mode(0o755)).unwrap();

        let conda_meta_dir = home.join(".conda");
        std::fs::create_dir_all(&conda_meta_dir).unwrap();
        std::fs::write(
            conda_meta_dir.join("environments.txt"),
            format!("# comment\n{}\n", custom_env.display()),
        )
        .unwrap();

        // 3. Sub-env under ~/miniconda3/envs/insar/bin
        let sub_env_bin = home.join("miniconda3/envs/insar/bin");
        std::fs::create_dir_all(&sub_env_bin).unwrap();

        // Simulate macOS Finder/Dock minimal PATH (/usr/bin:/bin).
        let search_dirs =
            build_deterministic_search_dirs(Some(OsStr::new("/usr/bin:/bin")), Some(home));
        assert!(search_dirs.contains(&mf_bin));
        assert!(search_dirs.contains(&custom_bin));
        assert!(search_dirs.contains(&sub_env_bin));

        // Verify node, npm, and Conda-installed ACP adapters are all discovered.
        let found_node = find_node_binary(&search_dirs).expect("Conda node must be found");
        let found_npm = find_npm_binary(&search_dirs).expect("Conda npm must be found");
        assert!(found_node.is_file());
        assert!(found_npm.is_file());

        let adapters = discover_builtin_adapters(&search_dirs);
        let gemini = adapters
            .iter()
            .find(|a| a.adapter_id == AcpAdapterId::GeminiCli)
            .unwrap();
        assert_eq!(gemini.status, AcpHealthStatus::Ready);
        let codex = adapters
            .iter()
            .find(|a| a.adapter_id == AcpAdapterId::CodexCli)
            .unwrap();
        assert_eq!(codex.status, AcpHealthStatus::Ready);
        assert_eq!(
            codex.executable.as_deref(),
            Some(strip_verbatim_prefix(&codex_acp).as_path())
        );

        // Verify explicit CONDA_PREFIX, MAMBA_ROOT_PREFIX, and Windows prefix layouts.
        let active_conda = home.join("active-conda-env");
        let mamba_root = home.join("mamba-root");
        let win_conda_dirs = collect_conda_search_dirs(
            Some(home),
            Some(OsStr::new("/win/localappdata")),
            Some(active_conda.as_os_str()),
            Some(mamba_root.as_os_str()),
            false,
            true,
        );
        assert!(win_conda_dirs.contains(&active_conda));
        assert!(win_conda_dirs.contains(&active_conda.join("Scripts")));
        assert!(win_conda_dirs.contains(&active_conda.join("Library").join("bin")));
        assert!(win_conda_dirs.contains(&mamba_root));
        assert!(win_conda_dirs.contains(&PathBuf::from("/win/localappdata").join("miniforge3")));
        assert!(win_conda_dirs.contains(
            &PathBuf::from("/win/localappdata")
                .join("miniconda3")
                .join("Library")
                .join("bin")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn find_node_and_npm_binaries_locate_executables_in_dirs() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let bin_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        assert!(find_node_binary(std::slice::from_ref(&bin_dir)).is_none());
        assert!(find_npm_binary(std::slice::from_ref(&bin_dir)).is_none());

        for name in ["node", "npm"] {
            let p = bin_dir.join(name);
            std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(
            find_node_binary(std::slice::from_ref(&bin_dir)).unwrap(),
            strip_verbatim_prefix(&bin_dir.join("node"))
        );
        assert_eq!(
            find_npm_binary(std::slice::from_ref(&bin_dir)).unwrap(),
            strip_verbatim_prefix(&bin_dir.join("npm"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn find_binary_in_dirs_preserves_symlink_argv0_and_checks_exec_bits() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let bin_dir = tmp.path().join("bin");
        let nonexec_dir = tmp.path().join("nonexec");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&nonexec_dir).unwrap();

        // Non-executable file in earlier dir must not shadow real binary.
        let fake = nonexec_dir.join("volta-tool");
        std::fs::write(&fake, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o644)).unwrap();

        let shim_target = bin_dir.join("volta-shim");
        std::fs::write(&shim_target, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&shim_target, std::fs::Permissions::from_mode(0o755)).unwrap();

        let symlink_path = bin_dir.join("volta-tool");
        std::os::unix::fs::symlink(&shim_target, &symlink_path).unwrap();

        let found = find_binary_in_dirs("volta-tool", &[nonexec_dir, bin_dir]).expect("found");
        assert_eq!(found, strip_verbatim_prefix(&symlink_path));
    }

    #[test]
    fn collect_search_dir_candidates_covers_unix_and_windows_locations() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path();
        let v18 = home.join(".nvm/versions/node/v18.20.0/bin");
        let v22 = home.join(".nvm/versions/node/v22.11.0/bin");
        std::fs::create_dir_all(&v18).unwrap();
        std::fs::create_dir_all(&v22).unwrap();

        let unix_cands =
            collect_search_dir_candidates(None, Some(home), None, None, None, true, false);
        assert!(unix_cands.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(unix_cands.contains(&PathBuf::from("/usr/local/bin")));
        assert!(unix_cands.contains(&home.join(".npm-global/bin")));
        assert!(unix_cands.contains(&home.join(".local/bin")));
        assert!(unix_cands.contains(&home.join(".volta/bin")));
        assert!(unix_cands.contains(&v22));
        assert!(unix_cands.contains(&v18));
        let pos_v22 = unix_cands.iter().position(|p| p == &v22).unwrap();
        let pos_v18 = unix_cands.iter().position(|p| p == &v18).unwrap();
        assert!(pos_v22 < pos_v18, "newer nvm version must be probed first");

        let appdata = OsStr::new("/win/appdata");
        let local_appdata = OsStr::new("/win/localappdata");
        let program_files = OsStr::new("/win/programfiles");
        let win_cands = collect_search_dir_candidates(
            None,
            Some(home),
            Some(appdata),
            Some(local_appdata),
            Some(program_files),
            false,
            true,
        );
        assert!(win_cands.contains(&home.join(".npm-global")));
        assert!(win_cands.contains(&PathBuf::from("/win/appdata").join("npm")));
        assert!(win_cands.contains(&PathBuf::from("/win/localappdata").join("Programs")));
        assert!(win_cands.contains(
            &PathBuf::from("/win/localappdata")
                .join("Programs")
                .join("nodejs")
        ));
        assert!(win_cands.contains(&PathBuf::from("/win/programfiles").join("nodejs")));
    }

    #[test]
    fn is_cmd_shim_recognizes_both_cmd_and_bat_case_insensitively() {
        assert!(is_cmd_shim(Path::new(r"C:\npm\claude-agent-acp.cmd")));
        assert!(is_cmd_shim(Path::new(r"C:\npm\codex-acp.CMD")));
        assert!(is_cmd_shim(Path::new(r"C:\npm\gemini.bat")));
        assert!(is_cmd_shim(Path::new(r"C:\npm\gemini.BAT")));
        assert!(!is_cmd_shim(Path::new(r"C:\npm\node.exe")));
        assert!(!is_cmd_shim(Path::new(r"C:\npm\cli.js")));
    }
}
