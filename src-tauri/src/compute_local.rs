//! Local host implementation of `ComputeTarget` (`LocalHostTarget`) and
//! controlled `geo_compute` execution pipeline.
//!
//! Security layers enforced here:
//! - Dual-zone workspace path policy (Zone R read-only, Zone W scripts/scratch
//!   in-place atomic overwrite, Zone F permanently forbidden).
//! - Clean subprocess environment (`env_clear()` + strict allowlist +
//!   `PROJ_NETWORK=OFF` + `NO_PROXY=*` + blocked credential prefixes).
//! - Isolated Python bootstrap (`python -I -s -c`) with `sys.addaudithook`
//!   network denial under `NetworkPolicy::Deny`.
//! - Bounded scratch budget (`SubprocessScratchBudget`), timeout polling,
//!   cooperative cancellation, and OS process-group termination with 10s grace.
//! - Log dehydration, secret redaction, truncation receipt parity, archive
//!   zip-bomb checks, numeric health checks (`0.0 != NoData`), and host-owned
//!   append-only `.eostage/lineage.jsonl` hash chaining.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use insar_agent::compute_target::{
    ComputeCapabilities, ComputeExecutionRequest, ComputeExecutionResult, ComputeTarget,
    ComputeTargetError, ComputeTargetKind, EnvFingerprint, NetworkPolicy,
};
use insar_agent::data_uri::DataURI;
use insar_agent::geo_compute::{
    append_lineage_entry, enforce_truncation_receipt_parity, filter_extra_env, inspect_zip_safety,
    sha256_file_cancellable, summarize_numeric_samples, validate_geo_compute_input,
    write_run_manifest, GeoComputeArtifact, GeoComputeHealthCheck, GeoComputeInput, GeoComputeLogs,
    GeoComputeOutput, GeoComputeScriptInfo, GeoComputeStatus, LineageEntry, LineageInput,
    LineageOutput, DEFAULT_MAX_SCRATCH_BYTES, DEFAULT_MAX_SCRATCH_FILES,
};
use insar_agent::local_files::{
    classify_workspace_path, write_atomic_in_place, WorkspacePathPolicy, WorkspaceZone,
};
use insar_agent::turn_guard::DEFAULT_CANCEL_GRACE_MS;
use insar_gis::SubprocessScratchBudget;
use serde_json::{json, Value};

const MAX_LOG_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_INSPECTED_ARTIFACTS: usize = 16;
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const RASTER_INSPECT_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Static isolated Python bootstrapper executed via `python -I -s -c`.
/// Installs an audit hook that denies outbound network access, subprocess
/// spawning, link creation, `dir_fd` escapes, and filesystem mutations outside
/// canonical `EOSTAGE_WORKSPACE_SCRATCH`.
const PYTHON_ISOLATED_BOOTSTRAP: &str = r#"import json, os, runpy, sys

script_path = sys.argv[1]
network_policy = sys.argv[2]
script_args = json.loads(sys.argv[3])
_scratch_root = os.path.realpath(os.environ.get("EOSTAGE_WORKSPACE_SCRATCH") or os.getcwd())
_scratch_norm = os.path.normcase(_scratch_root)
_O_DIRECTORY = getattr(os, "O_DIRECTORY", 0)

def _is_loopback(addr):
    try:
        host = addr[0] if isinstance(addr, (tuple, list)) and addr else str(addr)
        h = str(host).strip().lower()
        return h in ("127.0.0.1", "::1", "localhost")
    except Exception:
        return False

def _in_scratch(raw_path):
    if raw_path is None:
        return True
    if isinstance(raw_path, int):
        return False
    try:
        p = os.fsdecode(raw_path)
    except Exception:
        return False
    if not p:
        return False
    if not os.path.isabs(p):
        p = os.path.join(os.getcwd(), p)
    resolved = os.path.normcase(os.path.realpath(p))
    return resolved == _scratch_norm or resolved.startswith(_scratch_norm + os.sep)

def _is_write_mode(mode, flags):
    if isinstance(mode, str) and any(ch in mode for ch in ("w", "a", "x", "+")):
        return True
    if isinstance(flags, int):
        write_mask = (
            getattr(os, "O_WRONLY", 1)
            | getattr(os, "O_RDWR", 2)
            | getattr(os, "O_CREAT", 0)
            | getattr(os, "O_TRUNC", 0)
            | getattr(os, "O_APPEND", 0)
        )
        if flags & write_mask:
            return True
    return False

_BLOCKED_SPAWN_EVENTS = (
    "subprocess.Popen",
    "os.system",
    "os.posix_spawn",
    "os.posix_spawnp",
    "os.exec",
    "os.spawn",
    "os.fork",
    "os.forkpty",
    "_posixsubprocess.fork_exec",
    "_winapi.CreateProcess",
    "os.startfile",
)
# Map mutating single-path events -> index where optional dir_fd sits.
_SINGLE_PATH_DIR_FD_INDEX = {
    "os.remove": 1,
    "os.unlink": 1,
    "os.rmdir": 1,
    "os.truncate": 1,
    "os.mkfifo": 2,
    "os.mknod": 2,
    "os.mkdir": 2,
    "os.chmod": 2,
    "os.lchmod": 2,
    "os.chflags": 2,
    "os.utime": 2,
    "os.chown": 3,
    "os.lchown": 3,
}

def _has_dir_fd(val):
    return val is not None and val != -1

def _audit_hook(event, args):
    if event in _BLOCKED_SPAWN_EVENTS or event.startswith(("_posixsubprocess.", "_winapi.CreateProcess")):
        raise PermissionError("EOSTAGE_SUBPROCESS_DENIED")
    if event in ("os.symlink", "os.link"):
        raise PermissionError("EOSTAGE_LINK_CREATION_DENIED")
    if network_policy == "deny":
        if event in ("socket.connect", "socket.bind", "socket.sendto", "socket.getaddrinfo", "urllib.Request", "http.client.connect"):
            raise PermissionError("EOSTAGE_NETWORK_DENIED")
    elif network_policy == "allow_localhost":
        if event == "socket.connect":
            if len(args) >= 2 and not _is_loopback(args[1]):
                raise PermissionError("EOSTAGE_NETWORK_DENIED")
        elif event == "socket.bind":
            if len(args) >= 2 and not _is_loopback(args[1]):
                raise PermissionError("EOSTAGE_NETWORK_DENIED")
    if event == "open" and len(args) >= 1:
        path = args[0]
        mode = args[1] if len(args) >= 2 else "r"
        flags = args[2] if len(args) >= 3 else 0
        if isinstance(path, int):
            if _is_write_mode(mode, flags):
                raise PermissionError("EOSTAGE_WRITE_OUTSIDE_SCRATCH_DENIED")
            return
        if _O_DIRECTORY and isinstance(flags, int) and (flags & _O_DIRECTORY) and not _in_scratch(path):
            raise PermissionError("EOSTAGE_DIR_FD_OUTSIDE_SCRATCH_DENIED")
        if mode is None and not _in_scratch(path):
            try:
                p_str = os.fsdecode(path)
                if p_str and os.path.isdir(p_str):
                    raise PermissionError("EOSTAGE_DIR_FD_OUTSIDE_SCRATCH_DENIED")
            except PermissionError:
                raise
            except Exception:
                pass
        if _is_write_mode(mode, flags) and not _in_scratch(path):
            raise PermissionError("EOSTAGE_WRITE_OUTSIDE_SCRATCH_DENIED")
    elif event in _SINGLE_PATH_DIR_FD_INDEX and len(args) >= 1:
        dir_fd_idx = _SINGLE_PATH_DIR_FD_INDEX[event]
        if len(args) > dir_fd_idx and _has_dir_fd(args[dir_fd_idx]):
            raise PermissionError("EOSTAGE_DIR_FD_OUTSIDE_SCRATCH_DENIED")
        if not _in_scratch(args[0]):
            raise PermissionError("EOSTAGE_FS_MUTATION_DENIED")
    elif event in ("os.rename", "os.replace") and len(args) >= 2:
        if len(args) >= 3 and any(_has_dir_fd(a) for a in args[2:]):
            raise PermissionError("EOSTAGE_DIR_FD_OUTSIDE_SCRATCH_DENIED")
        if not _in_scratch(args[0]) or not _in_scratch(args[1]):
            raise PermissionError("EOSTAGE_FS_MUTATION_DENIED")

def _deny_spawn(*_args, **_kwargs):
    raise PermissionError("EOSTAGE_SUBPROCESS_DENIED")

# Defense-in-depth: CPython builds may not emit audit events for direct
# _posixsubprocess.fork_exec calls, so replace the entrypoint before user code runs.
try:
    import _posixsubprocess as _ps
    _ps.fork_exec = _deny_spawn
except Exception:
    pass
try:
    import _winapi as _wa
    if hasattr(_wa, "CreateProcess"):
        _wa.CreateProcess = _deny_spawn
except Exception:
    pass

sys.addaudithook(_audit_hook)
sys.argv = [script_path] + list(script_args)
runpy.run_path(script_path, run_name="__main__")
"#;

/// Static read-only raster health inspection micro-script executed via
/// `python -I -s -c` after a successful compute run when `auto_inspect = true`.
/// Uses decimated reads (`<= 512x512`) so multi-GB rasters stay bounded in RAM.
const PYTHON_RASTER_INSPECT: &str = r#"import json, sys

path = sys.argv[1]
try:
    import numpy as np
    import rasterio
    from rasterio.enums import Resampling
except Exception as exc:
    print(json.dumps({"ok": False, "reason": str(exc)}))
    sys.exit(0)

with rasterio.open(path) as ds:
    out_h = max(1, min(int(ds.height), 512))
    out_w = max(1, min(int(ds.width), 512))
    arr = ds.read(1, out_shape=(out_h, out_w), resampling=Resampling.nearest).astype("float64")
    nodata = ds.nodata
    flat = arr.reshape(-1)
    samples = [None if (v != v) else (float("inf") if v == float("inf") else (float("-inf") if v == float("-inf") else float(v))) for v in flat.tolist()]
    print(json.dumps({
        "ok": True,
        "crs": ds.crs.to_string() if ds.crs else None,
        "shape": [int(ds.count), int(ds.height), int(ds.width)],
        "dtype": str(ds.dtypes[0]) if ds.dtypes else None,
        "nodata": None if nodata is None else float(nodata),
        "samples": samples,
    }))
"#;

#[derive(Debug, Clone)]
pub struct DetectedPythonEnv {
    pub kind: String,
    pub name: String,
    pub python_bin: PathBuf,
    pub env_prefix: Option<PathBuf>,
    pub python_version: String,
    pub key_packages: BTreeMap<String, String>,
}

/// Discovers Conda/Mamba/Miniforge/Pixi environments (reusing
/// `external_gis_bridge`), workspace `.venv`, `~/.local/share/uv/python`, and
/// system Python fallback.
pub fn discover_python_environments(
    app_data_dir: &Path,
    workspace_root: Option<&Path>,
) -> Vec<DetectedPythonEnv> {
    let mut envs = Vec::new();
    let mut seen_bins = std::collections::HashSet::new();

    // 1. Trusted host toolchains FIRST (Conda / Mamba / Miniforge / Pixi).
    // Never default to an untrusted workspace-local .venv ahead of host envs.
    let report = crate::external_gis_bridge::inspect_external_gis_toolchains(
        app_data_dir,
        app_data_dir,
        false,
    );
    let conda_envs = report.map(|r| r.conda_environments).unwrap_or_default();
    for c in conda_envs {
        let bin = PathBuf::from(&c.python_path);
        let canon = fs::canonicalize(&bin).unwrap_or_else(|_| bin.clone());
        if !seen_bins.insert(canon) {
            continue;
        }
        let mut pkgs = BTreeMap::new();
        for p in c.geo_packages {
            pkgs.insert(p, "detected".to_owned());
        }
        envs.push(DetectedPythonEnv {
            kind: if c.source == "pixi" {
                "pixi".to_owned()
            } else {
                "conda".to_owned()
            },
            name: c.name,
            python_bin: bin,
            env_prefix: Some(PathBuf::from(c.env_prefix)),
            python_version: c.python_version.unwrap_or_default(),
            key_packages: pkgs,
        });
    }

    // 3. uv-managed Python installations under ~/.local/share/uv/python
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let uv_root = home.join(".local/share/uv/python");
        if let Ok(entries) = fs::read_dir(&uv_root) {
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            dirs.sort();
            for dir in dirs {
                #[cfg(windows)]
                let cand = dir.join("python.exe");
                #[cfg(not(windows))]
                let cand = dir.join("bin/python3");
                if let Ok(canon) = fs::canonicalize(&cand) {
                    if crate::log_dehydrator::is_safe_executable_file(&canon)
                        && seen_bins.insert(canon)
                    {
                        let name = dir
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("uv")
                            .to_owned();
                        envs.push(DetectedPythonEnv {
                            kind: "uv".to_owned(),
                            name,
                            python_bin: cand,
                            env_prefix: Some(dir),
                            python_version: String::new(),
                            key_packages: BTreeMap::new(),
                        });
                    }
                }
            }
        }
    }

    // 4. System python3 fallback (safe regular executable on PATH or standard paths)
    #[cfg(not(windows))]
    let system_candidates = [
        PathBuf::from("/usr/bin/python3"),
        PathBuf::from("/opt/homebrew/bin/python3"),
        PathBuf::from("/usr/local/bin/python3"),
    ];
    #[cfg(windows)]
    let system_candidates: [PathBuf; 0] = [];
    for cand in system_candidates {
        if let Ok(canon) = fs::canonicalize(&cand) {
            if crate::log_dehydrator::is_safe_executable_file(&canon) && seen_bins.insert(canon) {
                envs.push(DetectedPythonEnv {
                    kind: "system".to_owned(),
                    name: "system".to_owned(),
                    python_bin: cand,
                    env_prefix: None,
                    python_version: String::new(),
                    key_packages: BTreeMap::new(),
                });
            }
        }
    }

    // Workspace-local .venv directories are intentionally excluded because
    // Python virtualenvs execute site-packages/*.pth hooks before -c bootstrap
    // installs sys.addaudithook.
    let _ = workspace_root;

    envs
}

fn select_python_env<'a>(
    envs: &'a [DetectedPythonEnv],
    requested: Option<&str>,
) -> Result<&'a DetectedPythonEnv, ComputeTargetError> {
    if envs.is_empty() {
        return Err(ComputeTargetError::EnvironmentUnavailable(
            "no Python environment detected on this machine".to_owned(),
        ));
    }
    if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = envs.iter().find(|e| e.name.eq_ignore_ascii_case(req)) {
            return Ok(found);
        }
        return Err(ComputeTargetError::EnvironmentUnavailable(format!(
            "requested Python environment '{req}' was not found"
        )));
    }
    Ok(&envs[0])
}

fn apply_compute_sanitized_env(
    cmd: &mut Command,
    env_info: &DetectedPythonEnv,
    scratch_dir: &Path,
    outputs_dir: &Path,
    mounts_json: &str,
    extra_env: &BTreeMap<String, String>,
) {
    cmd.env_clear();
    #[cfg(unix)]
    const SAFE_KEYS: &[&str] = &["PATH", "LANG", "LC_ALL", "LC_CTYPE", "TERM"];
    #[cfg(windows)]
    const SAFE_KEYS: &[&str] = &[
        "PATH",
        "SYSTEMROOT",
        "COMSPEC",
        "WINDIR",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "COMMONPROGRAMFILES",
        "OS",
        "PROCESSOR_ARCHITECTURE",
        "PATHEXT",
    ];
    for key in SAFE_KEYS {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    if let Some(prefix) = &env_info.env_prefix {
        if env_info.kind == "conda" || env_info.kind == "pixi" {
            cmd.env("CONDA_PREFIX", prefix);
        }
    }
    // Redirect home/cache directories into scratch so scripts never read real user profiles.
    cmd.env("HOME", scratch_dir);
    cmd.env("USERPROFILE", scratch_dir);
    cmd.env("APPDATA", scratch_dir);
    cmd.env("LOCALAPPDATA", scratch_dir);
    cmd.env("XDG_CACHE_HOME", scratch_dir);
    cmd.env("MPLCONFIGDIR", scratch_dir);

    // Disable outbound networking in PROJ and GDAL native curl/VSI drivers.
    cmd.env("PROJ_NETWORK", "OFF");
    cmd.env("CPL_VSIL_CURL_ALLOWED_EXTENSIONS", "NONE");
    cmd.env("GDAL_DISABLE_READDIR_ON_OPEN", "EMPTY_DIR");
    cmd.env("GDAL_HTTP_TIMEOUT", "1");
    cmd.env("NO_PROXY", "*");
    cmd.env("no_proxy", "*");
    cmd.env("TMPDIR", scratch_dir);
    cmd.env("TEMP", scratch_dir);
    cmd.env("TMP", scratch_dir);

    // Inject only the three read-only workspace protocol variables.
    cmd.env("EOSTAGE_WORKSPACE_SCRATCH", scratch_dir);
    cmd.env("EOSTAGE_OUTPUTS_DIR", outputs_dir);
    cmd.env("EOSTAGE_MOUNTS_JSON", mounts_json);

    for (k, v) in extra_env {
        cmd.env(k, v);
    }
}

fn check_scratch_budget(
    scratch_dir: &Path,
    budget: &SubprocessScratchBudget,
) -> Result<(), String> {
    let mut bytes: u64 = 0;
    let mut files: usize = 0;
    let mut stack = vec![scratch_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                files = files.saturating_add(1);
                bytes = bytes.saturating_add(meta.len());
                if files > budget.max_scratch_files {
                    return Err(format!(
                        "scratch file count {files} exceeds limit {}",
                        budget.max_scratch_files
                    ));
                }
                if bytes > budget.max_scratch_bytes {
                    return Err(format!(
                        "scratch byte usage {bytes} exceeds limit {}",
                        budget.max_scratch_bytes
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Terminates the child process group on Unix (`SIGTERM` -> up to `grace` ->
/// `SIGKILL`), or kills the child process directly on Windows.
fn terminate_child_with_grace(child: &mut Child, grace: Duration) {
    #[cfg(unix)]
    {
        let pid = child.id() as libc::pid_t;
        if pid > 0 {
            // Send SIGTERM to the entire process group created with process_group(0).
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
            }
        }
        let start = Instant::now();
        while start.elapsed() < grace {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        if pid > 0 {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        let _ = child.wait();
    }
    #[cfg(not(unix))]
    {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let pid_str = child.id().to_string();
            let _ = Command::new("taskkill")
                .args(["/F", "/T", "/PID", &pid_str])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = grace;
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn spawn_pipe_reader<R: Read + Send + 'static>(
    reader: R,
    max_bytes: usize,
) -> thread::JoinHandle<(String, bool)> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut truncated = false;
        let mut chunk = [0u8; 8192];
        let mut reader = reader;
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if buf.len() < max_bytes {
                        let take = (max_bytes - buf.len()).min(n);
                        buf.extend_from_slice(&chunk[..take]);
                        if take < n {
                            truncated = true;
                        }
                    } else {
                        truncated = true;
                    }
                }
                Err(_) => break,
            }
        }
        (String::from_utf8_lossy(&buf).into_owned(), truncated)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileSnapshotMeta {
    size: u64,
    mtime_ns: u128,
}

fn snapshot_scratch_files(scratch_root: &Path) -> HashMap<PathBuf, FileSnapshotMeta> {
    let mut map = HashMap::new();
    let mut stack = vec![scratch_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str == ".runs" || name_str.starts_with('.') {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let mtime_ns = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                map.insert(
                    path,
                    FileSnapshotMeta {
                        size: meta.len(),
                        mtime_ns,
                    },
                );
            }
        }
    }
    map
}

fn artifact_kind_of(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("tif" | "tiff") => "geotiff",
        Some("h5" | "he5" | "hdf" | "nc") => "hdf5",
        Some("geojson" | "gpkg" | "shp" | "kml" | "kmz") => "geojson",
        Some("png" | "jpg" | "jpeg") => "png",
        Some("csv" | "tsv" | "xlsx" | "json" | "parquet") => "table",
        _ => "other",
    }
}

fn run_raster_health_check(
    env_info: &DetectedPythonEnv,
    raster_path: &Path,
    scratch_dir: &Path,
    cancel_flag: &Arc<AtomicBool>,
) -> Option<GeoComputeHealthCheck> {
    let mut cmd = Command::new(&env_info.python_bin);
    cmd.args(["-I", "-s", "-c", PYTHON_RASTER_INSPECT])
        .arg(raster_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let empty_env = BTreeMap::new();
    apply_compute_sanitized_env(
        &mut cmd,
        env_info,
        scratch_dir,
        scratch_dir,
        "{}",
        &empty_env,
    );
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().ok()?;
    let stdout_handle = child
        .stdout
        .take()
        .map(|out| spawn_pipe_reader(out, 4 * 1024 * 1024));
    let started = Instant::now();
    let status = loop {
        if let Ok(Some(st)) = child.try_wait() {
            break st;
        }
        if cancel_flag.load(Ordering::Acquire) || started.elapsed() >= RASTER_INSPECT_TIMEOUT {
            terminate_child_with_grace(&mut child, Duration::from_millis(200));
            return None;
        }
        thread::sleep(Duration::from_millis(25));
    };
    if !status.success() {
        return None;
    }
    let (stdout_text, _) = stdout_handle.and_then(|h| h.join().ok())?;
    let parsed: Value = serde_json::from_str(&stdout_text).ok()?;
    if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let crs = parsed.get("crs").and_then(Value::as_str).map(str::to_owned);
    let shape: Vec<usize> = parsed
        .get("shape")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_u64().map(|n| n as usize))
                .collect()
        })
        .unwrap_or_default();
    let dtype = parsed
        .get("dtype")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let nodata = parsed.get("nodata").and_then(Value::as_f64);
    let samples: Vec<f64> = parsed
        .get("samples")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(|v| v.as_f64().unwrap_or(f64::NAN)).collect())
        .unwrap_or_default();
    Some(summarize_numeric_samples(
        &samples, nodata, crs, shape, dtype,
    ))
}

/// Redacts absolute host filesystem path tokens inline while preserving
/// multi-line Python tracebacks (exception classes, line numbers, messages) so
/// callers can inspect and fix failing scripts without leaking local paths.
pub fn redact_paths_preserve_trace(raw: &str, workspace_root: Option<&Path>) -> String {
    let mut text = raw.to_owned();
    if let Some(ws) = workspace_root {
        let ws_str = ws.to_string_lossy();
        if !ws_str.is_empty() {
            text = text.replace(ws_str.as_ref(), "<workspace>");
            let ws_slash = ws_str.replace('\\', "/");
            if ws_slash != ws_str {
                text = text.replace(&ws_slash, "<workspace>");
            }
        }
        if let Ok(canon) = fs::canonicalize(ws) {
            let c_str = canon.to_string_lossy();
            if !c_str.is_empty() {
                text = text.replace(c_str.as_ref(), "<workspace>");
                let c_slash = c_str.replace('\\', "/");
                if c_slash != c_str {
                    text = text.replace(&c_slash, "<workspace>");
                }
            }
        }
    }

    let mut out_lines = Vec::new();
    for line in text.lines() {
        let mut tokens = Vec::new();
        for tok in line.split_inclusive(|c: char| {
            c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | '(')
        }) {
            let lower = tok.to_ascii_lowercase();
            let has_path = lower.contains("file://")
                || lower.contains("/users/")
                || lower.contains("/home/")
                || lower.contains("/private/var/")
                || lower.contains("/var/")
                || lower.contains("/tmp/")
                || lower.contains(":\\")
                || lower.contains("\\\\")
                || lower.contains(":/");
            if has_path {
                let delim = tok
                    .chars()
                    .last()
                    .filter(|c| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | '('))
                    .map(|c| c.to_string())
                    .unwrap_or_default();
                tokens.push(format!("<path>{delim}"));
            } else {
                tokens.push(tok.to_owned());
            }
        }
        out_lines.push(tokens.concat());
    }
    let mut joined = out_lines.join("\n");
    if raw.ends_with('\n') && !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

fn rfc3339_utc_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Local-host implementation of the `ComputeTarget` execution protocol.
pub struct LocalHostTarget {
    target_id: String,
    app_data_dir: PathBuf,
    workspace_policy: WorkspacePathPolicy,
    cancel_grace: Duration,
}

impl LocalHostTarget {
    pub fn new(app_data_dir: PathBuf, workspace_policy: WorkspacePathPolicy) -> Self {
        Self {
            target_id: "local".to_owned(),
            app_data_dir,
            workspace_policy,
            cancel_grace: Duration::from_millis(DEFAULT_CANCEL_GRACE_MS),
        }
    }

    pub fn with_cancel_grace(mut self, grace: Duration) -> Self {
        self.cancel_grace = grace;
        self
    }

    fn execute_with_details(
        &self,
        req: &ComputeExecutionRequest,
        cancel_flag: &Arc<AtomicBool>,
    ) -> Result<(ComputeExecutionResult, bool), ComputeTargetError> {
        let extra_env = filter_extra_env(&req.extra_env)
            .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;

        let script_path = self.resolve_uri(&req.script_path)?;
        let working_dir = self.resolve_uri(&req.working_dir)?;
        let outputs_dir = self.resolve_uri(&req.scratch_outputs_dir)?;

        // Enforce dual-zone policy: script and working_dir must live in Zone W.
        let script_zone = classify_workspace_path(&script_path, &self.workspace_policy)
            .map_err(|e| ComputeTargetError::AccessDenied(e.to_string()))?;
        if !matches!(
            script_zone,
            WorkspaceZone::WritableScripts | WorkspaceZone::WritableScratch
        ) {
            return Err(ComputeTargetError::AccessDenied(format!(
                "script path must reside in writable scripts/ or scratch/: {}",
                script_path.display()
            )));
        }
        let work_zone = classify_workspace_path(&working_dir, &self.workspace_policy)
            .map_err(|e| ComputeTargetError::AccessDenied(e.to_string()))?;
        if work_zone != WorkspaceZone::WritableScratch {
            return Err(ComputeTargetError::AccessDenied(format!(
                "working_dir must reside in writable scratch/: {}",
                working_dir.display()
            )));
        }
        let out_zone = classify_workspace_path(&outputs_dir, &self.workspace_policy)
            .map_err(|e| ComputeTargetError::AccessDenied(e.to_string()))?;
        if out_zone != WorkspaceZone::WritableScratch {
            return Err(ComputeTargetError::AccessDenied(format!(
                "outputs_dir must reside in writable scratch/: {}",
                outputs_dir.display()
            )));
        }

        if !script_path.is_file() {
            return Err(ComputeTargetError::InvalidRequest(format!(
                "script does not exist: {}",
                script_path.display()
            )));
        }
        fs::create_dir_all(&working_dir)
            .map_err(|e| ComputeTargetError::ExecutionFailed(e.to_string()))?;
        fs::create_dir_all(&outputs_dir)
            .map_err(|e| ComputeTargetError::ExecutionFailed(e.to_string()))?;

        // Build read-only mount alias map; refuse Zone F mounts unconditionally.
        let mut mounts_map: BTreeMap<String, String> = BTreeMap::new();
        for binding in &req.read_only_mounts {
            let local_mount = self.resolve_uri(&binding.uri)?;
            let zone = classify_workspace_path(&local_mount, &self.workspace_policy)
                .map_err(|e| ComputeTargetError::AccessDenied(e.to_string()))?;
            if zone == WorkspaceZone::Forbidden {
                return Err(ComputeTargetError::AccessDenied(format!(
                    "mount '{}' points to a forbidden location",
                    binding.alias
                )));
            }
            mounts_map.insert(
                binding.alias.clone(),
                local_mount.to_string_lossy().into_owned(),
            );
        }
        let mounts_json = serde_json::to_string(&mounts_map)
            .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;
        let args_json = serde_json::to_string(&req.extra_args)
            .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;

        let envs = discover_python_environments(
            &self.app_data_dir,
            Some(&self.workspace_policy.workspace_root),
        );
        let chosen = select_python_env(&envs, req.env_profile.as_deref())?;

        let before = snapshot_scratch_files(&working_dir);
        let budget = SubprocessScratchBudget {
            max_scratch_bytes: req.max_scratch_bytes,
            max_scratch_files: req.max_scratch_files,
            timeout: Duration::from_millis(req.timeout_ms),
            poll_interval: POLL_INTERVAL,
        };
        let net_mode = match req.network_policy {
            NetworkPolicy::Deny => "deny",
            NetworkPolicy::AllowLocalhost => "allow_localhost",
        };

        let mut cmd = Command::new(&chosen.python_bin);
        cmd.args(["-I", "-s", "-c", PYTHON_ISOLATED_BOOTSTRAP])
            .arg(&script_path)
            .arg(net_mode)
            .arg(&args_json)
            .current_dir(&working_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        apply_compute_sanitized_env(
            &mut cmd,
            chosen,
            &working_dir,
            &outputs_dir,
            &mounts_json,
            &extra_env,
        );
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let started = Instant::now();
        let mut child = cmd
            .spawn()
            .map_err(|e| ComputeTargetError::ExecutionFailed(format!("spawn failed: {e}")))?;
        let stdout_handle = child
            .stdout
            .take()
            .map(|out| spawn_pipe_reader(out, MAX_LOG_OUTPUT_BYTES * 4));
        let stderr_handle = child
            .stderr
            .take()
            .map(|err| spawn_pipe_reader(err, MAX_LOG_OUTPUT_BYTES * 4));

        let timeout = Duration::from_millis(req.timeout_ms);
        let mut timed_out = false;
        let mut cancelled = false;
        let exit_code: i32;

        loop {
            if let Ok(Some(status)) = child.try_wait() {
                exit_code = status.code().unwrap_or(-1);
                break;
            }
            if cancel_flag.load(Ordering::Acquire) {
                cancelled = true;
                terminate_child_with_grace(&mut child, self.cancel_grace);
                exit_code = 130;
                break;
            }
            if started.elapsed() >= timeout {
                timed_out = true;
                terminate_child_with_grace(&mut child, self.cancel_grace);
                exit_code = 124;
                break;
            }
            if let Err(budget_err) = check_scratch_budget(&working_dir, &budget) {
                terminate_child_with_grace(&mut child, self.cancel_grace);
                return Err(ComputeTargetError::ExecutionFailed(format!(
                    "scratch budget exceeded: {budget_err}"
                )));
            }
            thread::sleep(POLL_INTERVAL);
        }

        let duration_ms = started.elapsed().as_millis() as u64;
        let (raw_out, out_pipe_trunc) = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let (raw_err, err_pipe_trunc) = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        let dehydrator =
            crate::log_dehydrator::inspect_log_dehydrator(None, None, &self.app_data_dir, false);
        let (dehyd_out, out_summary) = crate::log_dehydrator::apply_output_dehydration(
            &raw_out,
            MAX_LOG_OUTPUT_BYTES,
            &dehydrator,
            &self.app_data_dir,
        );
        let (dehyd_err, err_summary) = crate::log_dehydrator::apply_output_dehydration(
            &raw_err,
            MAX_LOG_OUTPUT_BYTES,
            &dehydrator,
            &self.app_data_dir,
        );
        let stdout_clean = crate::external_gis_bridge::redact_sensitive_text(&dehyd_out);
        let stderr_clean = crate::external_gis_bridge::redact_sensitive_text(&dehyd_err);
        let truncated = out_pipe_trunc
            || err_pipe_trunc
            || out_summary.head_tail_elided_lines > 0
            || err_summary.head_tail_elided_lines > 0
            || raw_out.len() > stdout_clean.len() && out_summary.kept_bytes < out_summary.raw_bytes
            || raw_err.len() > stderr_clean.len() && err_summary.kept_bytes < err_summary.raw_bytes;

        let after = snapshot_scratch_files(&working_dir);
        let mut produced_artifacts = Vec::new();
        for (path, meta) in after {
            let changed = match before.get(&path) {
                None => true,
                Some(prev) => prev != &meta,
            };
            if changed {
                produced_artifacts.push(DataURI::File { path });
            }
        }
        produced_artifacts.sort_by_key(DataURI::to_canonical_string);

        Ok((
            ComputeExecutionResult {
                run_id: req.run_id.clone(),
                target_id: self.target_id.clone(),
                exit_code,
                timed_out,
                cancelled,
                duration_ms,
                stdout_dehydrated: stdout_clean,
                stderr_dehydrated: stderr_clean,
                env_fingerprint: EnvFingerprint {
                    kind: chosen.kind.clone(),
                    name: chosen.name.clone(),
                    python_version: chosen.python_version.clone(),
                    key_packages: chosen.key_packages.clone(),
                },
                produced_artifacts,
            },
            truncated,
        ))
    }
}

impl ComputeTarget for LocalHostTarget {
    fn target_id(&self) -> &str {
        &self.target_id
    }

    fn capabilities(&self) -> ComputeCapabilities {
        ComputeCapabilities {
            target_id: self.target_id.clone(),
            kind: ComputeTargetKind::LocalHost,
            supports_gpu: false,
            supports_network_isolation: true,
            supported_uri_schemes: vec!["file".to_owned()],
        }
    }

    fn resolve_uri(&self, uri: &DataURI) -> Result<PathBuf, ComputeTargetError> {
        match uri {
            DataURI::File { path } => Ok(path.clone()),
            other => Err(ComputeTargetError::UnsupportedUriScheme(
                other.scheme().to_owned(),
            )),
        }
    }

    fn execute(
        &self,
        req: &ComputeExecutionRequest,
        cancel_flag: &Arc<AtomicBool>,
    ) -> Result<ComputeExecutionResult, ComputeTargetError> {
        self.execute_with_details(req, cancel_flag).map(|(r, _)| r)
    }
}

/// Executes a validated `geo_compute` tool call against a local workspace,
/// writing `script_content` in place when provided, capturing output artifacts
/// and health checks, enforcing truncation receipt parity, and appending one
/// hash-chained record to `.eostage/lineage.jsonl` (host Rust only).
pub fn execute_geo_compute_request(
    app_data_dir: &Path,
    workspace_policy: &WorkspacePathPolicy,
    mount_bindings: &[insar_agent::compute_target::MountBinding],
    input: &GeoComputeInput,
    session_id: Option<&str>,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<GeoComputeOutput, String> {
    let normalized_script_rel =
        validate_geo_compute_input(input).map_err(|e| format!("GEO_COMPUTE_INVALID: {e}"))?;

    let script_abs = workspace_policy.workspace_root.join(&normalized_script_rel);
    if let Some(content) = input.script_content.as_deref() {
        write_atomic_in_place(&script_abs, content.as_bytes(), workspace_policy)
            .map_err(|e| format!("GEO_COMPUTE_WRITE_DENIED: {e}"))?;
    }
    let script_sha256 = sha256_file_cancellable(&script_abs, Some(cancel_flag))
        .map_err(|e| format!("GEO_COMPUTE_SCRIPT_MISSING: {e}"))?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let run_id = format!("gc_{}_{}", std::process::id(), nonce);
    let run_dir = workspace_policy.scratch_dir.join(".runs").join(&run_id);
    fs::create_dir_all(&run_dir).map_err(|e| format!("GEO_COMPUTE_RUN_DIR_FAILED: {e}"))?;
    let outputs_dir = workspace_policy.scratch_dir.join("outputs");
    fs::create_dir_all(&outputs_dir).map_err(|e| format!("GEO_COMPUTE_OUTPUTS_DIR_FAILED: {e}"))?;

    // Filter mounts by requested aliases when input_mounts is non-empty.
    let selected_mounts: Vec<_> = if input.input_mounts.is_empty() {
        mount_bindings.to_vec()
    } else {
        mount_bindings
            .iter()
            .filter(|m| input.input_mounts.contains(&m.alias))
            .cloned()
            .collect()
    };

    let req = ComputeExecutionRequest {
        run_id: run_id.clone(),
        workspace_id: input.workspace_id.clone(),
        script_path: DataURI::File { path: script_abs },
        working_dir: DataURI::File {
            path: workspace_policy.scratch_dir.clone(),
        },
        read_only_mounts: selected_mounts.clone(),
        scratch_outputs_dir: DataURI::File {
            path: outputs_dir.clone(),
        },
        env_profile: input.env_name.clone(),
        extra_args: input.args.clone(),
        extra_env: BTreeMap::new(),
        network_policy: NetworkPolicy::Deny,
        timeout_ms: input.timeout_sec.saturating_mul(1000),
        max_scratch_bytes: DEFAULT_MAX_SCRATCH_BYTES,
        max_scratch_files: DEFAULT_MAX_SCRATCH_FILES,
    };

    let target = LocalHostTarget::new(app_data_dir.to_path_buf(), workspace_policy.clone());
    let (res, truncated) = target
        .execute_with_details(&req, cancel_flag)
        .map_err(|e| format!("GEO_COMPUTE_EXEC_FAILED: {e}"))?;

    // Persist combined dehydrated log inside scratch/.runs/<run_id>/combined.log.
    let combined_log_path = run_dir.join("combined.log");
    let combined_text = format!(
        "=== STDOUT ===\n{}\n=== STDERR ===\n{}\n",
        res.stdout_dehydrated, res.stderr_dehydrated
    );
    if let Ok(mut fh) = File::create(&combined_log_path) {
        let _ = fh.write_all(combined_text.as_bytes());
    }
    let full_log_rel_path = format!("scratch/.runs/{run_id}/combined.log");

    let mut status = if res.cancelled {
        GeoComputeStatus::Cancelled
    } else if res.timed_out {
        GeoComputeStatus::TimedOut
    } else if res.exit_code == 0 {
        GeoComputeStatus::Succeeded
    } else {
        GeoComputeStatus::Failed
    };

    // Inspect produced artifacts (zip-bomb guard + optional numeric health check).
    let envs = discover_python_environments(app_data_dir, Some(&workspace_policy.workspace_root));
    let inspect_env = select_python_env(&envs, input.env_name.as_deref()).ok();
    let mut artifacts = Vec::new();
    for uri in res.produced_artifacts.iter().take(MAX_INSPECTED_ARTIFACTS) {
        if cancel_flag.load(Ordering::Acquire) {
            status = GeoComputeStatus::Cancelled;
            break;
        }
        let DataURI::File { path } = uri else {
            continue;
        };
        let Ok(meta) = fs::metadata(path) else {
            continue;
        };
        let kind = artifact_kind_of(path);
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            inspect_zip_safety(path).map_err(|e| format!("GEO_COMPUTE_ARCHIVE_REJECTED: {e}"))?;
        }
        let rel_path = path
            .strip_prefix(&workspace_policy.workspace_root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let sha256 = match sha256_file_cancellable(path, Some(cancel_flag)) {
            Ok(digest) => digest,
            Err(_) if cancel_flag.load(Ordering::Acquire) => {
                status = GeoComputeStatus::Cancelled;
                break;
            }
            Err(err) => return Err(format!("GEO_COMPUTE_HASH_FAILED: {err}")),
        };
        let health_check =
            if input.auto_inspect && status == GeoComputeStatus::Succeeded && kind == "geotiff" {
                inspect_env.and_then(|env| {
                    run_raster_health_check(env, path, &workspace_policy.scratch_dir, cancel_flag)
                })
            } else {
                None
            };
        artifacts.push(GeoComputeArtifact {
            rel_path,
            uri: uri.to_canonical_string(),
            kind: kind.to_owned(),
            size_bytes: meta.len(),
            sha256,
            health_check,
            quicklook: None,
        });
    }

    let lineage_entry_id = format!("lin_{}_{}", std::process::id(), nonce);
    let lineage_inputs: Vec<LineageInput> = selected_mounts
        .iter()
        .map(|m| LineageInput {
            alias: m.alias.clone(),
            uri: m.uri.to_canonical_string(),
            access: if m.read_only {
                "read_only_mount".to_owned()
            } else {
                "scratch_root".to_owned()
            },
        })
        .collect();
    let lineage_outputs: Vec<LineageOutput> = artifacts
        .iter()
        .map(|a| LineageOutput {
            rel_path: a.rel_path.clone(),
            sha256: a.sha256.clone(),
            size_bytes: a.size_bytes,
            valid_fraction: a.health_check.as_ref().map(|h| h.valid_fraction),
            crs: a.health_check.as_ref().and_then(|h| h.crs.clone()),
        })
        .collect();

    let lineage_entry = LineageEntry {
        schema_version: 1,
        lineage_entry_id: lineage_entry_id.clone(),
        run_id: run_id.clone(),
        workspace_id: input.workspace_id.clone(),
        session_id: session_id.map(str::to_owned),
        timestamp_utc: rfc3339_utc_now(),
        target_id: res.target_id.clone(),
        inputs: lineage_inputs,
        script: GeoComputeScriptInfo {
            rel_path: normalized_script_rel.clone(),
            sha256: script_sha256.clone(),
        },
        args: input.args.clone(),
        env_fingerprint: res.env_fingerprint.clone(),
        exit_code: res.exit_code,
        duration_ms: res.duration_ms,
        outputs: lineage_outputs,
        prev_entry_sha256: String::new(),
    };
    append_lineage_entry(&workspace_policy.lineage_log, lineage_entry)
        .map_err(|e| format!("GEO_COMPUTE_LINEAGE_FAILED: {e}"))?;

    let mut manifest = json!({
        "schema_version": 1,
        "run_id": run_id,
        "lineage_entry_id": lineage_entry_id,
        "workspace_id": input.workspace_id,
        "script_rel_path": normalized_script_rel,
        "script_sha256": script_sha256,
        "exit_code": res.exit_code,
        "truncated": truncated,
        "complete": !truncated,
        "duration_ms": res.duration_ms,
        "artifact_count": artifacts.len(),
    });
    enforce_truncation_receipt_parity(&mut manifest, truncated);
    let _ = write_run_manifest(&run_dir, &manifest);

    // Ensure logs receipt parity: complete is always strictly `!truncated`.
    let mut logs_json = json!({
        "stdout": res.stdout_dehydrated,
        "stderr": res.stderr_dehydrated,
        "truncated": truncated,
        "complete": !truncated,
        "full_log_rel_path": full_log_rel_path,
    });
    enforce_truncation_receipt_parity(&mut logs_json, truncated);
    let logs: GeoComputeLogs = serde_json::from_value(logs_json).unwrap_or(GeoComputeLogs {
        stdout: res.stdout_dehydrated,
        stderr: res.stderr_dehydrated,
        truncated,
        complete: !truncated,
        full_log_rel_path: Some(full_log_rel_path),
    });

    Ok(GeoComputeOutput {
        run_id,
        workspace_id: input.workspace_id.clone(),
        target_id: res.target_id,
        status,
        exit_code: res.exit_code,
        duration_ms: res.duration_ms,
        script: GeoComputeScriptInfo {
            rel_path: normalized_script_rel,
            sha256: script_sha256,
        },
        env_fingerprint: res.env_fingerprint,
        logs,
        artifacts,
        lineage_entry_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_agent::compute_target::MountBinding;
    use insar_agent::geo_compute::verify_lineage_chain;
    use std::sync::atomic::AtomicU64;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_workspace(tag: &str) -> (PathBuf, PathBuf, WorkspacePathPolicy) {
        let root = std::env::temp_dir().join(format!(
            "eostage-compute-local-{tag}-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let app_data = root.join("app_data");
        let ws = root.join("ws");
        let mount = root.join("raw_mount");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(ws.join("scripts")).unwrap();
        fs::create_dir_all(ws.join("scratch/outputs")).unwrap();
        fs::create_dir_all(&mount).unwrap();
        let policy = WorkspacePathPolicy::from_workspace_root(ws, vec![mount]);
        (root, app_data, policy)
    }

    #[test]
    fn executes_script_in_place_with_env_isolation_network_deny_and_lineage() {
        let (root, app_data, policy) = temp_workspace("sandbox");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let mount_path = policy.read_only_mounts[0].clone();
        let mounts = vec![MountBinding {
            alias: "raw".to_owned(),
            uri: DataURI::File { path: mount_path },
            read_only: true,
        }];
        let cancel = Arc::new(AtomicBool::new(false));

        // 1. Run v1 checking sanitized env + network denial.
        let v1_script = r#"import json, os, socket
net_denied = False
try:
    socket.create_connection(("1.1.1.1", 80), timeout=1)
except PermissionError as exc:
    net_denied = "EOSTAGE_NETWORK_DENIED" in str(exc)
except OSError:
    net_denied = True
print(json.dumps({
    "proj_network": os.environ.get("PROJ_NETWORK"),
    "no_proxy": os.environ.get("NO_PROXY"),
    "has_secret": "EOSTAGE_TEST_SECRET" in os.environ or "AWS_SECRET_ACCESS_KEY" in os.environ,
    "has_mounts": "EOSTAGE_MOUNTS_JSON" in os.environ,
    "net_denied": net_denied,
}))
out = os.path.join(os.environ["EOSTAGE_OUTPUTS_DIR"], "summary.json")
with open(out, "w", encoding="utf-8") as fh:
    fh.write('{"v": 1}')
"#;
        let out1 = execute_geo_compute_request(
            &app_data,
            &policy,
            &mounts,
            &GeoComputeInput {
                workspace_id: "ws-test".into(),
                script_rel_path: "scripts/check.py".into(),
                script_content: Some(v1_script.into()),
                env_name: None,
                args: vec![],
                input_mounts: vec!["raw".into()],
                timeout_sec: 30,
                auto_inspect: false,
            },
            Some("sess-1"),
            &cancel,
        )
        .expect("v1 compute succeeds");
        assert_eq!(out1.status, GeoComputeStatus::Succeeded);
        let parsed: Value = serde_json::from_str(out1.logs.stdout.trim()).unwrap();
        assert_eq!(parsed["proj_network"], json!("OFF"));
        assert_eq!(parsed["no_proxy"], json!("*"));
        assert_eq!(parsed["has_secret"], json!(false));
        assert_eq!(parsed["has_mounts"], json!(true));
        assert_eq!(parsed["net_denied"], json!(true));
        assert!(out1
            .artifacts
            .iter()
            .any(|a| a.rel_path.ends_with("summary.json")));

        // 2. Overwrite script in place and re-run; ensure zero _1.py clutter and valid hash chain.
        let out2 = execute_geo_compute_request(
            &app_data,
            &policy,
            &mounts,
            &GeoComputeInput {
                workspace_id: "ws-test".into(),
                script_rel_path: "scripts/check.py".into(),
                script_content: Some("print('v2-ok')\n".into()),
                env_name: None,
                args: vec![],
                input_mounts: vec![],
                timeout_sec: 30,
                auto_inspect: false,
            },
            Some("sess-1"),
            &cancel,
        )
        .expect("v2 compute succeeds");
        assert_eq!(out2.status, GeoComputeStatus::Succeeded);
        assert!(out2.logs.stdout.contains("v2-ok"));
        let scripts: Vec<String> = fs::read_dir(&policy.scripts_dir)
            .unwrap()
            .filter_map(|e| e.ok().and_then(|e| e.file_name().into_string().ok()))
            .collect();
        assert_eq!(scripts, vec!["check.py".to_owned()]);
        assert_eq!(verify_lineage_chain(&policy.lineage_log).unwrap(), 2);

        let manifest_path = policy
            .scratch_dir
            .join(".runs")
            .join(&out2.run_id)
            .join("run_manifest.json");
        assert!(manifest_path.is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cancels_running_subprocess_group_promptly() {
        let (root, app_data, policy) = temp_workspace("cancel");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let script_path = policy.scripts_dir.join("sleep_forever.py");
        fs::write(&script_path, "import time\ntime.sleep(30)\n").unwrap();

        let target = LocalHostTarget::new(app_data, policy.clone())
            .with_cancel_grace(Duration::from_millis(200));
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_trigger = Arc::clone(&cancel);
        let trigger = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            cancel_trigger.store(true, Ordering::Release);
        });

        let req = ComputeExecutionRequest {
            run_id: "run-cancel".into(),
            workspace_id: "ws-test".into(),
            script_path: DataURI::File { path: script_path },
            working_dir: DataURI::File {
                path: policy.scratch_dir.clone(),
            },
            read_only_mounts: vec![],
            scratch_outputs_dir: DataURI::File {
                path: policy.scratch_dir.join("outputs"),
            },
            env_profile: None,
            extra_args: vec![],
            extra_env: BTreeMap::new(),
            network_policy: NetworkPolicy::Deny,
            timeout_ms: 15_000,
            max_scratch_bytes: DEFAULT_MAX_SCRATCH_BYTES,
            max_scratch_files: DEFAULT_MAX_SCRATCH_FILES,
        };
        let started = Instant::now();
        let res = target
            .execute(&req, &cancel)
            .expect("cancel returns result");
        let _ = trigger.join();
        assert!(res.cancelled);
        assert!(started.elapsed() < Duration::from_secs(5));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn audit_hook_blocks_write_outside_scratch_and_subprocess_spawn() {
        let (root, app_data, policy) = temp_workspace("audit-hook");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let mount_path = policy.read_only_mounts[0].clone();
        let mount_target = mount_path.join("immutable.txt");
        let mounts = vec![MountBinding {
            alias: "raw".to_owned(),
            uri: DataURI::File {
                path: mount_path.clone(),
            },
            read_only: true,
        }];
        let cancel = Arc::new(AtomicBool::new(false));
        let script = r#"import json, os, subprocess
mounts = json.loads(os.environ["EOSTAGE_MOUNTS_JSON"])
ro_file = os.path.join(mounts["raw"], "immutable.txt")
write_blocked = False
try:
    with open(ro_file, "w", encoding="utf-8") as fh:
        fh.write("tampered")
except PermissionError as exc:
    write_blocked = "EOSTAGE_WRITE_OUTSIDE_SCRATCH_DENIED" in str(exc)

spawn_blocked = False
try:
    subprocess.Popen(["true"])
except PermissionError as exc:
    spawn_blocked = "EOSTAGE_SUBPROCESS_DENIED" in str(exc)

print(json.dumps({
    "write_blocked": write_blocked,
    "spawn_blocked": spawn_blocked,
    "cpl_vsi_none": os.environ.get("CPL_VSIL_CURL_ALLOWED_EXTENSIONS") == "NONE",
    "home_isolated": os.environ.get("HOME") == os.environ.get("EOSTAGE_WORKSPACE_SCRATCH"),
}))
"#;
        let out = execute_geo_compute_request(
            &app_data,
            &policy,
            &mounts,
            &GeoComputeInput {
                workspace_id: "ws-audit".into(),
                script_rel_path: "scripts/probe_isolation.py".into(),
                script_content: Some(script.into()),
                env_name: None,
                args: vec![],
                input_mounts: vec!["raw".into()],
                timeout_sec: 30,
                auto_inspect: false,
            },
            Some("sess-audit"),
            &cancel,
        )
        .expect("probe runs");
        assert_eq!(out.status, GeoComputeStatus::Succeeded);
        let parsed: Value = serde_json::from_str(out.logs.stdout.trim()).unwrap();
        assert_eq!(parsed["write_blocked"], json!(true));
        assert_eq!(parsed["spawn_blocked"], json!(true));
        assert_eq!(parsed["cpl_vsi_none"], json!(true));
        assert_eq!(parsed["home_isolated"], json!(true));
        assert!(!mount_target.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn audit_hook_blocks_dir_fd_symlink_and_low_level_spawns() {
        let (root, app_data, policy) = temp_workspace("audit-hook-r2");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let mount_path = policy.read_only_mounts[0].clone();
        let existing_ro = mount_path.join("scene.tif");
        fs::write(&existing_ro, b"KEEP").unwrap();
        let injected_ro = mount_path.join("injected.txt");
        let mounts = vec![MountBinding {
            alias: "raw".to_owned(),
            uri: DataURI::File { path: mount_path },
            read_only: true,
        }];
        let cancel = Arc::new(AtomicBool::new(false));
        let script = r#"import json, os
mounts = json.loads(os.environ["EOSTAGE_MOUNTS_JSON"])
ro_dir = mounts["raw"]
scratch = os.environ["EOSTAGE_WORKSPACE_SCRATCH"]

dir_fd_blocked = False
try:
    dfd = os.open(ro_dir, os.O_RDONLY)
    try:
        fd = os.open("injected.txt", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o644, dir_fd=dfd)
        os.close(fd)
    finally:
        os.close(dfd)
except PermissionError as exc:
    dir_fd_blocked = "EOSTAGE_DIR_FD_OUTSIDE_SCRATCH_DENIED" in str(exc) or "EOSTAGE_WRITE_OUTSIDE_SCRATCH_DENIED" in str(exc)

symlink_blocked = False
try:
    deep = os.path.join(scratch, "a", "b", "c")
    os.makedirs(deep, exist_ok=True)
    os.chdir(deep)
    os.symlink("../..", os.path.join(scratch, "escape_link"))
except PermissionError as exc:
    symlink_blocked = "EOSTAGE_LINK_CREATION_DENIED" in str(exc)

forkpty_blocked = False
try:
    os.forkpty()
except PermissionError as exc:
    forkpty_blocked = "EOSTAGE_SUBPROCESS_DENIED" in str(exc)
except AttributeError:
    forkpty_blocked = True

posix_spawn_blocked = False
try:
    os.posix_spawnp("true", ["true"], {})
except PermissionError as exc:
    posix_spawn_blocked = "EOSTAGE_SUBPROCESS_DENIED" in str(exc)
except AttributeError:
    posix_spawn_blocked = True

fork_exec_blocked = False
try:
    import _posixsubprocess
    try:
        _posixsubprocess.fork_exec([b"/usr/bin/true"], [b"/usr/bin/true"], True, (), None, None, -1, -1, -1, -1, -1, -1, -1, 3, False, False, -1, -1, None, -1, -1, None, False)
    except TypeError:
        _posixsubprocess.fork_exec([b"/usr/bin/true"], [b"/usr/bin/true"], True, (), None, None, -1, -1, -1, -1, -1, -1, -1, -1, False, False, None, None, None, None)
except PermissionError as exc:
    fork_exec_blocked = "EOSTAGE_SUBPROCESS_DENIED" in str(exc)
except (ImportError, AttributeError):
    fork_exec_blocked = True

print(json.dumps({
    "dir_fd_blocked": dir_fd_blocked,
    "symlink_blocked": symlink_blocked,
    "forkpty_blocked": forkpty_blocked,
    "posix_spawn_blocked": posix_spawn_blocked,
    "fork_exec_blocked": fork_exec_blocked,
}))
"#;
        let out = execute_geo_compute_request(
            &app_data,
            &policy,
            &mounts,
            &GeoComputeInput {
                workspace_id: "ws-audit-r2".into(),
                script_rel_path: "scripts/probe_r2.py".into(),
                script_content: Some(script.into()),
                env_name: None,
                args: vec![],
                input_mounts: vec!["raw".into()],
                timeout_sec: 30,
                auto_inspect: false,
            },
            Some("sess-audit-r2"),
            &cancel,
        )
        .expect("probe r2 runs");
        assert_eq!(
            out.status,
            GeoComputeStatus::Succeeded,
            "stderr={}",
            out.logs.stderr
        );
        let parsed: Value = serde_json::from_str(out.logs.stdout.trim()).unwrap();
        assert_eq!(parsed["dir_fd_blocked"], json!(true));
        assert_eq!(parsed["symlink_blocked"], json!(true));
        assert_eq!(parsed["forkpty_blocked"], json!(true));
        assert_eq!(parsed["posix_spawn_blocked"], json!(true));
        assert_eq!(parsed["fork_exec_blocked"], json!(true));
        assert!(existing_ro.exists());
        assert!(!injected_ro.exists());

        // Verify inline traceback redaction preserves exception class and line info.
        let tb = "Traceback (most recent call last):\n  File \"/tmp/ws/scripts/ndvi.py\", line 12, in <module>\nZeroDivisionError: division by zero\n";
        let scrubbed = redact_paths_preserve_trace(tb, Some(Path::new("/tmp/ws")));
        assert!(scrubbed.contains("ZeroDivisionError: division by zero"));
        assert!(scrubbed.contains("line 12"));
        assert!(!scrubbed.contains("/tmp/ws"));
        let trace_safe =
            crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({"stderr": scrubbed}));
        assert!(trace_safe["stderr"]
            .as_str()
            .unwrap()
            .contains("ZeroDivisionError: division by zero"));

        let _ = fs::remove_dir_all(&root);
    }
}
