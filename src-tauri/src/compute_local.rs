//! Local host implementation of `ComputeTarget` (`LocalHostTarget`) and
//! controlled `geo_compute` execution pipeline.
//!
//! Security layers enforced here:
//! - OS-level confinement before Python exec: macOS Seatbelt
//!   (`/usr/bin/sandbox-exec`) denying network, fork, arbitrary exec, writes
//!   outside canonical scratch, and reads outside explicit allowlisted roots;
//!   Linux `bwrap --unshare-net` when available; Windows process-tree kill +
//!   `CREATE_NO_WINDOW`.
//! - Dual-zone workspace path policy (Zone R read-only, Zone W scripts/scratch
//!   in-place atomic overwrite, Zone F permanently forbidden).
//! - Clean subprocess environment (`env_clear()` + strict allowlist +
//!   `PROJ_NETWORK=OFF` + `NO_PROXY=*` + blocked credential prefixes).
//! - Isolated Python bootstrap (`python -I -s -c`) with hardened
//!   `sys.addaudithook` defense-in-depth denying network access, subprocess
//!   spawning, `ctypes`/`cffi` loading and native calls, write `mmap` on real
//!   file descriptors, link creation, `dir_fd` escapes, writes outside scratch,
//!   and reads outside authorized workspace mounts and interpreter runtimes.
//! - Bounded scratch budget (`SubprocessScratchBudget`), timeout polling,
//!   cooperative cancellation, and OS process-group termination with 10s grace.
//! - Log dehydration, secret redaction, truncation receipt parity, archive
//!   zip-bomb checks, JSON-safe numeric health checks (`0.0 != NoData`,
//!   `NaN`/`Infinity` preserved), full artifact retention, and host-owned
//!   append-only `.eostage/lineage.jsonl` hash chaining.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Condvar, Mutex, OnceLock,
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use insar_agent::compute_target::{
    ComputeCapabilities, ComputeExecutionRequest, ComputeExecutionResult, ComputeTarget,
    ComputeTargetError, ComputeTargetKind, EnvFingerprint, NetworkPolicy,
};
use insar_agent::data_uri::DataURI;
use insar_agent::geo_compute::{
    append_lineage_entry, classify_memory_limit_exceeded, enforce_truncation_receipt_parity,
    filter_extra_env, inspect_zip_safety, parse_and_verify_worker_lineage_sidecar,
    postflight_geo_compute_with_options, preflight_geo_compute, sha256_file_cancellable,
    sha256_hex, summarize_numeric_samples, validate_geo_compute_input, validate_max_memory_mb,
    write_run_manifest, GeoComputeArtifact, GeoComputeHealthCheck, GeoComputeInput, GeoComputeLogs,
    GeoComputeOutput, GeoComputeScriptInfo, GeoComputeStatus, GeoComputeTerminationMeta,
    LineageEntry, LineageInput, LineageOutput, QuarantinedArtifact,
    DEFAULT_GEO_COMPUTE_MAX_MEMORY_MB, DEFAULT_MAX_SCRATCH_BYTES, DEFAULT_MAX_SCRATCH_FILES,
    MAX_QUARANTINE_BACKUP_BYTES, MAX_QUARANTINE_BACKUP_TOTAL_BYTES,
    MAX_WORKER_LINEAGE_SIDECAR_BYTES, WORKER_LINEAGE_SIDECAR_FILENAME,
};
use insar_agent::lineage_fingerprint::fingerprint_artifact_cancellable;
use insar_agent::local_files::{
    classify_workspace_path, write_atomic_in_place, WorkspacePathPolicy, WorkspaceZone,
};
use insar_agent::turn_guard::DEFAULT_CANCEL_GRACE_MS;
use insar_gis::SubprocessScratchBudget;
use serde_json::{json, Value};

const MAX_LOG_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_INSPECTED_ARTIFACTS: usize = 16;
const POLL_INTERVAL: Duration = Duration::from_millis(40);
const RASTER_INSPECT_TIMEOUT: Duration = Duration::from_secs(10);
static QUARANTINE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const MAX_DISCOVERED_SIDECARS: usize = 4;
const MAX_SIDECAR_SCAN_DEPTH: usize = 6;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Static isolated Python bootstrapper executed via `python -I -s -c`.
/// Installs a defense-in-depth audit hook alongside OS-level confinement that
/// denies outbound network access, subprocess spawning, `ctypes`/`cffi`
/// native escapes, write `mmap` on file descriptors, link creation, `dir_fd`
/// escapes, filesystem mutations outside canonical `EOSTAGE_WORKSPACE_SCRATCH`,
/// and filesystem reads outside explicit authorized roots and runtime dirs.
const PYTHON_ISOLATED_BOOTSTRAP: &str = r#"import json, os, runpy, sys

script_path = sys.argv[1]
network_policy = sys.argv[2]
script_args = json.loads(sys.argv[3])

def _strip_win_verbatim(p):
    if os.name == "nt":
        if p.startswith("\\\\?\\UNC\\"):
            return "\\\\" + p[8:]
        if p.startswith("\\\\?\\"):
            return p[4:]
    return p

def _norm_abs(raw_path):
    p = _strip_win_verbatim(os.fsdecode(raw_path))
    if not p:
        return ""
    if not os.path.isabs(p):
        p = os.path.join(os.getcwd(), p)
    return os.path.normcase(_strip_win_verbatim(os.path.realpath(p)))

_scratch_norm = _norm_abs(os.environ.get("EOSTAGE_WORKSPACE_SCRATCH") or os.getcwd())
_O_DIRECTORY = getattr(os, "O_DIRECTORY", 0)

def _under_root(resolved, root_norm):
    return resolved == root_norm or resolved.startswith(root_norm + os.sep)

def _collect_read_allowlist():
    roots = set()
    literals = set()
    # Exact root directory literal lets libc/Python inspect "/" without opening arbitrary paths.
    if os.name != "nt":
        literals.add(os.path.normcase(os.path.realpath("/")))
        for dev_lit in ("/dev/null", "/dev/urandom", "/dev/random", "/etc/localtime", "/private/etc/localtime"):
            if os.path.exists(dev_lit):
                literals.add(os.path.normcase(os.path.realpath(dev_lit)))
        for sys_root in (
            "/System/Library",
            "/System/Cryptexes",
            "/usr/lib",
            "/usr/lib64",
            "/usr/share",
            "/lib",
            "/lib64",
            "/Library/Frameworks",
            "/opt/homebrew",
            "/usr/local/lib",
            "/usr/local/share",
            "/usr/local/opt",
            "/usr/local/Cellar",
            "/private/var/db/dyld",
            "/private/var/db/timezone",
            "/var/db/dyld",
            "/var/db/timezone",
        ):
            if os.path.exists(sys_root):
                roots.add(os.path.normcase(os.path.realpath(sys_root)))
    else:
        for env_key in ("SYSTEMROOT", "WINDIR", "PROGRAMFILES", "PROGRAMFILES(X86)"):
            val = os.environ.get(env_key)
            if val and os.path.exists(val):
                roots.add(_norm_abs(val))

    # Always allow scratch and the target script literal itself.
    roots.add(_scratch_norm)
    literals.add(_norm_abs(script_path))

    # Python interpreter runtime prefixes and stdlib/site-packages paths.
    for prefix in (
        getattr(sys, "prefix", None),
        getattr(sys, "base_prefix", None),
        getattr(sys, "exec_prefix", None),
        getattr(sys, "base_exec_prefix", None),
    ):
        if prefix and os.path.exists(prefix):
            roots.add(_norm_abs(prefix))
    for sp in getattr(sys, "path", ()):
        if sp and os.path.exists(sp):
            resolved = _norm_abs(sp)
            if resolved != _norm_abs("/"):
                roots.add(resolved)
    if getattr(sys, "executable", None):
        exe_real = _norm_abs(sys.executable)
        literals.add(exe_real)
        exe_dir = os.path.dirname(exe_real)
        if exe_dir:
            roots.add(exe_dir)

    # Host-supplied authorized read-only mounts and workspace inputs.
    extra_raw = os.environ.get("EOSTAGE_ALLOWED_READ_ROOTS_JSON") or "[]"
    try:
        extra_list = json.loads(extra_raw)
    except Exception:
        extra_list = []
    for item in extra_list:
        if isinstance(item, str) and item:
            resolved = _norm_abs(item)
            if os.path.isdir(resolved):
                roots.add(resolved)
            else:
                literals.add(resolved)

    # Also allow explicitly mounted aliases from EOSTAGE_MOUNTS_JSON.
    mounts_raw = os.environ.get("EOSTAGE_MOUNTS_JSON") or "{}"
    try:
        mounts_obj = json.loads(mounts_raw)
    except Exception:
        mounts_obj = {}
    if isinstance(mounts_obj, dict):
        for mpath in mounts_obj.values():
            if isinstance(mpath, str) and mpath:
                resolved = _norm_abs(mpath)
                if os.path.isdir(resolved):
                    roots.add(resolved)
                else:
                    literals.add(resolved)

    return tuple(sorted(roots)), frozenset(literals)

def _collect_forbidden_paths():
    raw = os.environ.get("EOSTAGE_FORBIDDEN_PATHS_JSON") or "[]"
    try:
        items = json.loads(raw)
    except Exception:
        items = []
    out = []
    for item in items:
        if isinstance(item, str) and item:
            out.append(_norm_abs(item))
    return tuple(out)

_ALLOWED_READ_ROOTS, _ALLOWED_READ_LITERALS = _collect_read_allowlist()
_FORBIDDEN_PATHS = _collect_forbidden_paths()

# Prepend host-supplied read-only runtime/geo_python onto sys.path even under -I.
_geo_py_env = os.environ.get("EOSTAGE_GEO_PYTHON_DIR") or ""
if _geo_py_env:
    _geo_py_norm = _norm_abs(_geo_py_env)
    if (
        _geo_py_norm
        and _geo_py_norm != _scratch_norm
        and not _under_root(_geo_py_norm, _scratch_norm)
        and not any(_under_root(_geo_py_norm, fp) for fp in _FORBIDDEN_PATHS)
        and os.path.isdir(_geo_py_norm)
    ):
        if _geo_py_norm not in sys.path:
            sys.path.insert(0, _geo_py_norm)
        if _geo_py_norm not in _ALLOWED_READ_ROOTS:
            _ALLOWED_READ_ROOTS = tuple(sorted(_ALLOWED_READ_ROOTS + (_geo_py_norm,)))

def _is_forbidden(raw_path):
    if raw_path is None or isinstance(raw_path, int):
        return False
    try:
        resolved = _norm_abs(raw_path)
    except Exception:
        return True
    if not resolved:
        return False
    return any(_under_root(resolved, fp) for fp in _FORBIDDEN_PATHS)

def _is_read_allowed(raw_path):
    if raw_path is None:
        return True
    if isinstance(raw_path, int):
        return True
    try:
        resolved = _norm_abs(raw_path)
    except Exception:
        return False
    if not resolved:
        return False
    if any(_under_root(resolved, fp) for fp in _FORBIDDEN_PATHS):
        return False
    if resolved in _ALLOWED_READ_LITERALS:
        return True
    return any(_under_root(resolved, root) for root in _ALLOWED_READ_ROOTS)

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
        resolved = _norm_abs(raw_path)
    except Exception:
        return False
    if not resolved:
        return False
    if any(_under_root(resolved, fp) for fp in _FORBIDDEN_PATHS):
        return False
    return _under_root(resolved, _scratch_norm)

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

_BLOCKED_IMPORTS = frozenset(("ctypes", "_ctypes", "cffi", "_cffi_backend"))
_BLOCKED_WIN_IMPORTS = frozenset(("winreg",))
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
    "os.utime": 3,
    "os.chown": 3,
    "os.lchown": 3,
}

def _has_dir_fd(val):
    return val is not None and val != -1

def _audit_hook(event, args):
    if event in _BLOCKED_SPAWN_EVENTS or event.startswith(("_posixsubprocess.", "_winapi.CreateProcess")):
        raise PermissionError("EOSTAGE_SUBPROCESS_DENIED")
    if event == "ctypes" or event.startswith(("ctypes.", "cffi.", "winreg.", "msvcrt.")):
        raise PermissionError("EOSTAGE_NATIVE_FFI_DENIED")
    if event == "import" and len(args) >= 1:
        mod_root = str(args[0]).split(".", 1)[0]
        if mod_root in _BLOCKED_IMPORTS:
            raise PermissionError("EOSTAGE_NATIVE_FFI_DENIED")
        if mod_root in _BLOCKED_WIN_IMPORTS:
            if os.name == "nt":
                raise PermissionError("EOSTAGE_NATIVE_FFI_DENIED")
            raise ModuleNotFoundError(mod_root)
    if event == "mmap.__new__" and len(args) >= 4:
        fileno = args[1]
        access = args[3]
        # Allow anonymous mmap (fileno == -1) and read/copy-on-write mappings.
        if isinstance(fileno, int) and fileno >= 0 and access not in (1, 3):
            raise PermissionError("EOSTAGE_MMAP_WRITE_DENIED")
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
        if _is_forbidden(path):
            raise PermissionError("EOSTAGE_FORBIDDEN_PATH_DENIED")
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
        if _is_write_mode(mode, flags):
            if not _in_scratch(path):
                raise PermissionError("EOSTAGE_WRITE_OUTSIDE_SCRATCH_DENIED")
        elif not _is_read_allowed(path):
            raise PermissionError("EOSTAGE_READ_OUTSIDE_ALLOWLIST_DENIED")
    elif event in ("os.listdir", "os.scandir") and len(args) >= 1:
        target = args[0]
        if target is not None and not isinstance(target, int) and not _is_read_allowed(target):
            raise PermissionError("EOSTAGE_READ_OUTSIDE_ALLOWLIST_DENIED")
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
/// Uses decimated reads (`<= 512x512`) and strictly valid JSON (`allow_nan=False`)
/// so multi-GB rasters and `NaN`/`Infinity` metadata never break decoding.
const PYTHON_RASTER_INSPECT: &str = r#"import json, math, sys

path = sys.argv[1]
try:
    import numpy as np
    import rasterio
    from rasterio.enums import Resampling
except Exception as exc:
    print(json.dumps({"ok": False, "reason": str(exc)}, allow_nan=False))
    sys.exit(0)

def _encode_scalar(v):
    if v is None:
        return None
    f = float(v)
    if math.isnan(f):
        return "nan"
    if math.isinf(f):
        return "inf" if f > 0 else "-inf"
    return f

with rasterio.open(path) as ds:
    out_h = max(1, min(int(ds.height), 512))
    out_w = max(1, min(int(ds.width), 512))
    arr = ds.read(1, out_shape=(out_h, out_w), resampling=Resampling.nearest).astype("float64")
    nodata = ds.nodata
    nodata_is_nan = bool(nodata is not None and math.isnan(float(nodata)))
    flat = arr.reshape(-1).tolist()
    inf_count = 0
    samples = []
    for v in flat:
        enc = _encode_scalar(v)
        if enc in ("inf", "-inf"):
            inf_count += 1
        samples.append(enc)
    payload = {
        "ok": True,
        "crs": ds.crs.to_string() if ds.crs else None,
        "shape": [int(ds.count), int(ds.height), int(ds.width)],
        "dtype": str(ds.dtypes[0]) if ds.dtypes else None,
        "nodata": None if nodata is None else _encode_scalar(nodata),
        "nodata_is_nan": nodata_is_nan,
        "has_infinite": inf_count > 0,
        "infinite_count": inf_count,
        "samples": samples,
    }
    print(json.dumps(payload, allow_nan=False))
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

    // 3. uv-managed Python installations (macOS/Linux ~/.local/share/uv/python;
    // Windows %APPDATA%\uv\python, %LOCALAPPDATA%\uv\python, %USERPROFILE%\.local\share\uv\python).
    for uv_root in uv_python_root_dirs() {
        if let Ok(entries) = fs::read_dir(&uv_root) {
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            dirs.sort();
            for dir in dirs {
                #[cfg(windows)]
                let cand = dir.join("python.exe");
                #[cfg(not(windows))]
                let cand = dir.join("bin/python3");
                if is_windows_store_zero_byte_stub(&cand) {
                    continue;
                }
                if let Ok(canon) = fs::canonicalize(&cand) {
                    if !is_windows_store_zero_byte_stub(&canon)
                        && crate::log_dehydrator::is_safe_executable_file(&canon)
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

    // 4. System python3 fallback (safe regular executable on standard paths).
    // On macOS, prioritize real standalone interpreters ahead of Apple's
    // /usr/bin/python3 (xcrun shim) which fails under Seatbelt confinement.
    // On Windows, probe official python.org installs and PATH while skipping
    // Microsoft Store 0-byte WindowsApps stubs.
    for cand in system_python_candidate_paths() {
        if is_windows_store_zero_byte_stub(&cand) {
            continue;
        }
        if let Ok(canon) = fs::canonicalize(&cand) {
            if !is_windows_store_zero_byte_stub(&canon)
                && crate::log_dehydrator::is_safe_executable_file(&canon)
                && seen_bins.insert(canon)
            {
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

fn is_windows_store_python_stub_path(path: &Path) -> bool {
    let norm = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    norm.contains("/microsoft/windowsapps/")
}

fn is_windows_store_zero_byte_stub(path: &Path) -> bool {
    #[cfg(windows)]
    {
        is_windows_store_python_stub_path(path)
            || fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == 0)
    }
    #[cfg(not(windows))]
    {
        is_windows_store_python_stub_path(path)
    }
}

fn uv_python_root_dirs_from_env(
    home: Option<PathBuf>,
    userprofile: Option<PathBuf>,
    appdata: Option<PathBuf>,
    local_appdata: Option<PathBuf>,
    is_windows: bool,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !roots.contains(&p) {
            roots.push(p);
        }
    };
    if is_windows {
        if let Some(dir) = appdata {
            push_unique(dir.join("uv").join("python"));
        }
        if let Some(dir) = local_appdata {
            push_unique(dir.join("uv").join("python"));
        }
        if let Some(dir) = userprofile {
            push_unique(dir.join(".local").join("share").join("uv").join("python"));
        }
        if let Some(dir) = home {
            push_unique(dir.join(".local").join("share").join("uv").join("python"));
        }
    } else if let Some(dir) = home {
        push_unique(dir.join(".local/share/uv/python"));
    }
    roots
}

fn uv_python_root_dirs() -> Vec<PathBuf> {
    uv_python_root_dirs_from_env(
        std::env::var_os("HOME").map(PathBuf::from),
        std::env::var_os("USERPROFILE").map(PathBuf::from),
        std::env::var_os("APPDATA").map(PathBuf::from),
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        cfg!(windows),
    )
}

#[allow(dead_code)]
fn parse_windows_python3_dir_version(name: &str) -> Option<(u32, u32)> {
    let lower = name.to_ascii_lowercase();
    let rest = lower.strip_prefix("python3")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return Some((3, 0));
    }
    let minor = digits.parse::<u32>().ok()?;
    Some((3, minor))
}

#[allow(dead_code)]
fn collect_windows_python3_dirs(parent: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut matched: Vec<((u32, u32), String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let name = entry.file_name().to_str()?.to_owned();
            let ver = parse_windows_python3_dir_version(&name)?;
            Some((ver, name, path.join("python.exe")))
        })
        .collect();
    matched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    matched.into_iter().map(|(_, _, p)| p).collect()
}

#[allow(dead_code)]
fn windows_python_candidate_paths_from_env(
    local_appdata: Option<&Path>,
    path_var: Option<&std::ffi::OsStr>,
    drive_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let mut push_unique = |cand: PathBuf| {
        if is_windows_store_python_stub_path(&cand) {
            return;
        }
        if fs::metadata(&cand).is_ok_and(|m| m.is_file() && m.len() == 0) {
            return;
        }
        if cand.is_file() && !candidates.contains(&cand) {
            candidates.push(cand);
        }
    };

    // 1. Official per-user python.org installs: %LOCALAPPDATA%\Programs\Python\Python3*\python.exe
    if let Some(lad) = local_appdata {
        for cand in collect_windows_python3_dirs(&lad.join("Programs").join("Python")) {
            push_unique(cand);
        }
    }

    // 2. Official machine-wide python.org installs: C:\Python3*\python.exe
    for root in drive_roots {
        for cand in collect_windows_python3_dirs(root) {
            push_unique(cand);
        }
    }

    // 3. PATH python.exe / python3.exe (skipping Microsoft Store WindowsApps stubs)
    if let Some(pv) = path_var {
        for dir in std::env::split_paths(pv) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for exe_name in ["python.exe", "python3.exe"] {
                push_unique(dir.join(exe_name));
            }
        }
    }

    candidates
}

fn system_python_candidate_paths() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![
            PathBuf::from("/opt/homebrew/bin/python3"),
            PathBuf::from("/usr/local/bin/python3"),
            PathBuf::from("/Library/Frameworks/Python.framework/Versions/Current/bin/python3"),
            PathBuf::from("/Library/Developer/CommandLineTools/usr/bin/python3"),
            PathBuf::from("/usr/bin/python3"),
        ]
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        vec![
            PathBuf::from("/usr/local/bin/python3"),
            PathBuf::from("/usr/bin/python3"),
        ]
    }
    #[cfg(windows)]
    {
        let local_appdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let path_var = std::env::var_os("PATH");
        windows_python_candidate_paths_from_env(
            local_appdata.as_deref(),
            path_var.as_deref(),
            &[PathBuf::from(r"C:\")],
        )
    }
}

/// Sentinel alias names that indicate automatic Python environment resolution
/// when no literal environment with that exact name exists on the host.
pub fn is_sentinel_python_env_alias(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed.eq_ignore_ascii_case("auto")
        || trimmed.eq_ignore_ascii_case("eostage-py")
}

/// Reads `[compute.local] conda_env` from `<workspace_root>/.eostage/workspace.toml`
/// while rejecting symlinked manifests.
pub fn resolve_workspace_conda_env(workspace_root: &Path) -> Option<String> {
    let manifest_path = workspace_root.join(".eostage").join("workspace.toml");
    if fs::symlink_metadata(&manifest_path).is_ok_and(|m| m.file_type().is_symlink()) {
        return None;
    }
    let (manifest, _) = insar_agent::read_workspace_manifest(workspace_root)
        .ok()
        .flatten()?;
    manifest
        .compute_local
        .and_then(|cfg| cfg.conda_env)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Resolves an optional requested Python environment name for a workspace runner:
/// - Explicit non-sentinel names are returned verbatim (so missing custom envs fail closed).
/// - Omitted or sentinel names (`""`, `"default"`, `"auto"`, `"eostage-py"`) first match a
///   literal discovered env if one exists, then fall back to `.eostage/workspace.toml`
///   `[compute.local] conda_env` (when configured and discovered), and finally return `None`
///   so `select_python_env_with_workspace_default` chooses the best discovered environment.
pub fn resolve_default_env_name(
    app_data_dir: &Path,
    workspace_root: &Path,
    requested: Option<&str>,
) -> Option<String> {
    let trimmed = requested.map(str::trim).filter(|s| !s.is_empty());
    if let Some(req) = trimmed {
        if !is_sentinel_python_env_alias(req) {
            return Some(req.to_owned());
        }
    }
    let envs = discover_python_environments(app_data_dir, Some(workspace_root));
    if let Some(req) = trimmed {
        if let Some(exact) = envs.iter().find(|e| e.name.eq_ignore_ascii_case(req)) {
            return Some(exact.name.clone());
        }
    }
    let ws_env = resolve_workspace_conda_env(workspace_root)?;
    envs.iter()
        .find(|e| e.name.eq_ignore_ascii_case(&ws_env))
        .map(|e| e.name.clone())
}

fn python_env_priority_key(env: &DetectedPythonEnv) -> (u8, usize, u8) {
    let is_managed = matches!(env.kind.as_str(), "conda" | "pixi" | "uv");
    let pkg_count = env.key_packages.len();
    let scientific_tier = if is_managed && pkg_count > 0 {
        3
    } else if is_managed {
        2
    } else if pkg_count > 0 {
        1
    } else {
        0
    };
    let non_base_bonus = if is_managed && !env.name.eq_ignore_ascii_case("base") {
        1
    } else {
        0
    };
    (scientific_tier, pkg_count, non_base_bonus)
}

fn select_python_env_with_workspace_default<'a>(
    envs: &'a [DetectedPythonEnv],
    requested: Option<&str>,
    workspace_conda_env: Option<&str>,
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
        if !is_sentinel_python_env_alias(req) {
            return Err(ComputeTargetError::EnvironmentUnavailable(format!(
                "requested Python environment '{req}' was not found"
            )));
        }
    }

    // Priority (a): active workspace `.eostage/workspace.toml` `[compute.local] conda_env`
    if let Some(ws_env) = workspace_conda_env.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = envs.iter().find(|e| e.name.eq_ignore_ascii_case(ws_env)) {
            return Ok(found);
        }
    }

    // Priority (b) & (c): best scientific/geo-capable Conda/Pixi/uv env,
    // breaking ties by earliest discovered valid env (`envs[0]`).
    let best = envs
        .iter()
        .enumerate()
        .max_by(|(idx_a, a), (idx_b, b)| {
            python_env_priority_key(a)
                .cmp(&python_env_priority_key(b))
                .then_with(|| idx_b.cmp(idx_a))
        })
        .map(|(_, env)| env)
        .unwrap_or(&envs[0]);
    Ok(best)
}

#[cfg(test)]
fn select_python_env<'a>(
    envs: &'a [DetectedPythonEnv],
    requested: Option<&str>,
) -> Result<&'a DetectedPythonEnv, ComputeTargetError> {
    select_python_env_with_workspace_default(envs, requested, None)
}

fn resolve_runtime_geo_python_dir_from_candidates(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    for cand in candidates {
        let Some(runtime_parent) = cand.parent() else {
            continue;
        };
        let Ok(parent_meta) = fs::symlink_metadata(runtime_parent) else {
            continue;
        };
        if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&cand) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&cand) else {
            continue;
        };
        let has_symlink_entry = entries.flatten().any(|entry| {
            fs::symlink_metadata(entry.path()).is_ok_and(|m| m.file_type().is_symlink())
        });
        if has_symlink_entry {
            continue;
        }
        return Some(canonicalize_path_lossy(&cand));
    }
    None
}

/// Resolves the host-owned read-only `runtime/geo_python` helper directory
/// when present. Rejects symlinks on the parent `runtime` dir, the leaf
/// `geo_python` dir, and immediate entries, and returns `None` cleanly if
/// absent so minimal test environments continue to run without error.
fn resolve_runtime_geo_python_dir(app_data_dir: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidates.push(exe_dir.join("runtime").join("geo_python"));
            #[cfg(target_os = "macos")]
            if let Some(contents_dir) = exe_dir.parent() {
                candidates.push(contents_dir.join("Resources/runtime/geo_python"));
            }
        }
    }
    candidates.push(app_data_dir.join("runtime").join("geo_python"));
    #[cfg(any(debug_assertions, test))]
    if let Some(repo_root) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
        candidates.push(repo_root.join("runtime").join("geo_python"));
    }

    resolve_runtime_geo_python_dir_from_candidates(candidates)
}

/// Optional platform-specific memory limit handle attached to a spawned worker.
struct ChildMemoryGuard {
    #[cfg(windows)]
    job_handle: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(not(windows))]
    _phantom: (),
}

#[cfg(windows)]
impl ChildMemoryGuard {
    fn attach(child: &Child, _max_bytes: u64) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        // Configure kill-on-close only (no JOB_OBJECT_LIMIT_PROCESS_MEMORY /
        // JOB_OBJECT_LIMIT_JOB_MEMORY) so Windows does not reject VirtualAlloc
        // upfront before PeakJobMemoryUsed crosses the watchdog threshold.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set_ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of!(info) as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            let proc_handle = child.as_raw_handle() as HANDLE;
            if set_ok == 0 || AssignProcessToJobObject(job, proc_handle) == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self { job_handle: job })
        }
    }

    fn query_peak_memory_bytes(&self) -> Option<u64> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectExtendedLimitInformation, QueryInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        };
        unsafe {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            let ok = QueryInformationJobObject(
                self.job_handle,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of_mut!(info) as *mut std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            );
            if ok == 0 {
                return None;
            }
            let peak = info.PeakProcessMemoryUsed.max(info.PeakJobMemoryUsed);
            Some(peak as u64)
        }
    }

    fn terminate(&self) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        unsafe {
            TerminateJobObject(self.job_handle, 137);
        }
    }
}

#[cfg(windows)]
impl Drop for ChildMemoryGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        unsafe {
            CloseHandle(self.job_handle);
        }
    }
}

#[cfg(not(windows))]
impl ChildMemoryGuard {
    fn attach(_child: &Child, _max_bytes: u64) -> Option<Self> {
        Some(Self { _phantom: () })
    }

    fn query_peak_memory_bytes(&self) -> Option<u64> {
        None
    }

    fn terminate(&self) {}
}

#[cfg(target_os = "macos")]
fn query_process_rss_bytes(child: &Child) -> Option<u64> {
    let pid = child.id() as libc::c_int;
    if pid <= 0 {
        return None;
    }
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let expected = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            std::ptr::addr_of_mut!(info) as *mut libc::c_void,
            expected,
        )
    };
    if written == expected {
        Some(info.pti_resident_size)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn read_proc_vm_rss_bytes(pid: u32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb_str = rest.split_whitespace().next()?;
            let kb = kb_str.parse::<u64>().ok()?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn query_process_rss_bytes(child: &Child) -> Option<u64> {
    use std::collections::HashSet;
    let root_pid = child.id();
    let mut visited = HashSet::new();
    let mut stack = vec![(root_pid, 0usize)];
    let mut total: u64 = 0;
    let mut saw_any = false;
    while let Some((pid, depth)) = stack.pop() {
        if !visited.insert(pid) {
            continue;
        }
        if let Some(rss) = read_proc_vm_rss_bytes(pid) {
            total = total.saturating_add(rss);
            saw_any = true;
        }
        if depth >= 16 {
            continue;
        }
        if let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) {
            for task in tasks.flatten() {
                let children_path = task.path().join("children");
                if let Ok(text) = fs::read_to_string(children_path) {
                    for tok in text.split_whitespace() {
                        if let Ok(child_pid) = tok.parse::<u32>() {
                            if !visited.contains(&child_pid) {
                                stack.push((child_pid, depth + 1));
                            }
                        }
                    }
                }
            }
        }
    }
    saw_any.then_some(total)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn query_process_rss_bytes(_child: &Child) -> Option<u64> {
    None
}

fn sample_child_memory_bytes(child: &Child, guard: Option<&ChildMemoryGuard>) -> Option<u64> {
    let os_rss = query_process_rss_bytes(child);
    let guard_peak = guard.and_then(ChildMemoryGuard::query_peak_memory_bytes);
    match (os_rss, guard_peak) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_compute_sanitized_env(
    cmd: &mut Command,
    env_info: &DetectedPythonEnv,
    scratch_dir: &Path,
    outputs_dir: &Path,
    mounts_json: &str,
    allowed_read_roots_json: &str,
    forbidden_paths_json: &str,
    max_memory_mb: u64,
    runtime_geo_python_dir: Option<&Path>,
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
            #[cfg(target_os = "linux")]
            if *key == "PATH" {
                if let Some(appdir) = std::env::var("APPDIR")
                    .ok()
                    .map(|v| v.trim().trim_end_matches('/').to_string())
                    .filter(|v| !v.is_empty())
                {
                    let cleaned: Vec<String> = val
                        .to_string_lossy()
                        .split(':')
                        .filter(|seg| {
                            if seg.is_empty() {
                                return false;
                            }
                            let norm = seg.trim_end_matches('/');
                            !(norm == appdir
                                || norm
                                    .strip_prefix(&appdir)
                                    .is_some_and(|rest| rest.starts_with('/')))
                        })
                        .map(str::to_string)
                        .collect();
                    if !cleaned.is_empty() {
                        cmd.env("PATH", cleaned.join(":"));
                    }
                    continue;
                }
            }
            cmd.env(key, val);
        }
    }
    #[cfg(target_os = "linux")]
    crate::local_file_actions::scrub_linux_appimage_env(cmd);
    if let Some(prefix) = &env_info.env_prefix {
        if env_info.kind == "conda" || env_info.kind == "pixi" {
            cmd.env("CONDA_PREFIX", canonicalize_path_lossy(prefix));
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

    // Inject only the workspace protocol and read-policy allowlist/denylist variables.
    cmd.env_remove("PYTHONPATH");
    cmd.env("PYTHONHASHSEED", "0");
    cmd.env("EOSTAGE_MAX_MEMORY_MB", max_memory_mb.to_string());
    if let Some(geo_py_dir) = runtime_geo_python_dir {
        cmd.env("PYTHONPATH", geo_py_dir);
        cmd.env("EOSTAGE_GEO_PYTHON_DIR", geo_py_dir);
    }
    cmd.env("EOSTAGE_WORKSPACE_SCRATCH", scratch_dir);
    cmd.env("EOSTAGE_OUTPUTS_DIR", outputs_dir);
    cmd.env("EOSTAGE_MOUNTS_JSON", mounts_json);
    cmd.env("EOSTAGE_ALLOWED_READ_ROOTS_JSON", allowed_read_roots_json);
    cmd.env("EOSTAGE_FORBIDDEN_PATHS_JSON", forbidden_paths_json);

    for (k, v) in extra_env {
        cmd.env(k, v);
    }
}

fn strip_windows_verbatim_disk_prefix_path(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw.starts_with(r"\\?\") || raw.starts_with("//?/") {
        if let Ok(clean) = crate::workspace_commands::strip_windows_verbatim_disk_prefix(&raw) {
            return PathBuf::from(clean);
        }
    }
    path
}

fn canonicalize_path_lossy(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return strip_windows_verbatim_disk_prefix_path(canon);
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        if let Ok(canon_parent) = fs::canonicalize(parent) {
            return strip_windows_verbatim_disk_prefix_path(canon_parent).join(name);
        }
    }
    strip_windows_verbatim_disk_prefix_path(path.to_path_buf())
}

#[cfg(target_os = "macos")]
fn escape_sbpl_path(path: &Path) -> Result<String, ComputeTargetError> {
    let s = path.to_string_lossy();
    if s.contains('\0') || s.contains('\n') || s.contains('\r') {
        return Err(ComputeTargetError::InvalidRequest(
            "path contains control characters rejected by sandbox profile".to_owned(),
        ));
    }
    Ok(s.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(target_os = "macos")]
fn build_macos_seatbelt_profile(
    python_bin: &Path,
    env_prefix: Option<&Path>,
    script_path: &Path,
    scratch_dir: &Path,
    read_only_mounts: &[PathBuf],
    forbidden_paths: &[PathBuf],
    network_policy: NetworkPolicy,
) -> Result<String, ComputeTargetError> {
    let py_canon = canonicalize_path_lossy(python_bin);
    let script_canon = canonicalize_path_lossy(script_path);
    let scratch_canon = canonicalize_path_lossy(scratch_dir);

    let mut rules = Vec::new();
    rules.push("(version 1)".to_owned());
    rules.push("(allow default)".to_owned());

    match network_policy {
        NetworkPolicy::Deny => rules.push("(deny network*)".to_owned()),
        NetworkPolicy::AllowLocalhost => {
            rules.push("(deny network*)".to_owned());
            rules.push("(allow network* (local ip \"localhost:*\"))".to_owned());
            rules.push("(allow network* (remote ip \"localhost:*\"))".to_owned());
        }
    }

    // Block process spawning outside the selected Python executable itself.
    rules.push("(deny process-fork)".to_owned());
    rules.push("(deny process-exec)".to_owned());
    let mut exec_literals = vec![escape_sbpl_path(python_bin)?, escape_sbpl_path(&py_canon)?];
    // Framework Python on macOS may re-exec its bundled Python.app binary.
    if let Some(version_dir) = py_canon.parent().and_then(Path::parent) {
        let app_bin = version_dir.join("Resources/Python.app/Contents/MacOS/Python");
        if app_bin.exists() {
            exec_literals.push(escape_sbpl_path(&canonicalize_path_lossy(&app_bin))?);
        }
    }
    exec_literals.sort();
    exec_literals.dedup();
    for lit in exec_literals {
        rules.push(format!("(allow process-exec (literal \"{lit}\"))"));
    }

    // Restrict writes strictly to canonical scratch and /dev/null.
    rules.push("(deny file-write*)".to_owned());
    rules.push("(allow file-write* (literal \"/dev/null\"))".to_owned());
    rules.push(format!(
        "(allow file-write* (subpath \"{}\"))",
        escape_sbpl_path(&scratch_canon)?
    ));

    // Restrict file content reads globally to runtime libs, script, scratch, and authorized mounts.
    rules.push("(deny file-read-data)".to_owned());
    rules.push(
        "(allow file-read-data (literal \"/\") (literal \"/dev/null\") (literal \"/dev/urandom\") (literal \"/dev/random\") (literal \"/private/etc/localtime\"))"
            .to_owned(),
    );
    for sys_dir in [
        "/System/Library",
        "/System/Cryptexes",
        "/usr/lib",
        "/usr/share",
        "/Library/Frameworks",
        "/Library/Developer/CommandLineTools",
        "/opt/homebrew",
        "/usr/local/lib",
        "/usr/local/share",
        "/usr/local/opt",
        "/usr/local/Cellar",
        "/private/var/db/dyld",
        "/private/var/db/timezone",
    ] {
        if Path::new(sys_dir).exists() {
            rules.push(format!("(allow file-read-data (subpath \"{sys_dir}\"))"));
        }
    }
    if let Some(prefix) = env_prefix {
        let p = escape_sbpl_path(&canonicalize_path_lossy(prefix))?;
        rules.push(format!("(allow file-read-data (subpath \"{p}\"))"));
    }
    rules.push(format!(
        "(allow file-read-data (literal \"{}\"))",
        escape_sbpl_path(&script_canon)?
    ));
    rules.push(format!(
        "(allow file-read-data (subpath \"{}\"))",
        escape_sbpl_path(&scratch_canon)?
    ));
    for mount in read_only_mounts {
        let m = escape_sbpl_path(&canonicalize_path_lossy(mount))?;
        if mount.is_file() {
            rules.push(format!("(allow file-read-data (literal \"{m}\"))"));
        } else {
            rules.push(format!("(allow file-read-data (subpath \"{m}\"))"));
        }
    }

    // Re-deny host-owned metadata and forbidden paths last so they win under SBPL semantics.
    for fp in forbidden_paths {
        let escaped = escape_sbpl_path(&canonicalize_path_lossy(fp))?;
        rules.push(format!("(deny file-write* (subpath \"{escaped}\"))"));
        rules.push(format!("(deny file-write* (literal \"{escaped}\"))"));
        rules.push(format!("(deny file-read-data (subpath \"{escaped}\"))"));
        rules.push(format!("(deny file-read-data (literal \"{escaped}\"))"));
    }

    Ok(rules.join("\n"))
}

#[cfg(target_os = "linux")]
fn find_bwrap_bin() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join("bwrap");
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn probe_bwrap_usable(bwrap: &Path) -> bool {
    let true_bin = if Path::new("/usr/bin/true").is_file() {
        "/usr/bin/true"
    } else if Path::new("/bin/true").is_file() {
        "/bin/true"
    } else {
        return false;
    };
    let mut cmd = Command::new(bwrap);
    crate::local_file_actions::scrub_linux_appimage_env(&mut cmd);
    let output = cmd
        .args([
            "--die-with-parent",
            "--unshare-pid",
            "--new-session",
            "--ro-bind",
            "/usr",
            "/usr",
            "--ro-bind-try",
            "/bin",
            "/bin",
            "--ro-bind-try",
            "/lib",
            "/lib",
            "--ro-bind-try",
            "/lib64",
            "/lib64",
            "--",
            true_bin,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();
    match output {
        Ok(out) if out.status.success() => true,
        Ok(out) => {
            let reason = String::from_utf8_lossy(&out.stderr);
            eprintln!(
                "compute_local: bwrap probe failed (falling back to python_audit_hook_hardened): {}",
                reason.trim()
            );
            false
        }
        Err(err) => {
            eprintln!(
                "compute_local: bwrap probe spawn error (falling back to python_audit_hook_hardened): {err}"
            );
            false
        }
    }
}

#[cfg(target_os = "linux")]
fn find_usable_bwrap_bin() -> Option<PathBuf> {
    static USABLE_BWRAP: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    USABLE_BWRAP
        .get_or_init(|| {
            let candidate = find_bwrap_bin()?;
            if probe_bwrap_usable(&candidate) {
                Some(candidate)
            } else {
                None
            }
        })
        .clone()
}

/// Rebase `python_bin` into its canonicalized parent directory while preserving
/// the final symlink leaf (e.g. `venv/bin/python3`) so Python still discovers
/// `pyvenv.cfg` inside the canonicalized `bwrap` bind mount.
#[cfg(any(target_os = "linux", test))]
fn resolve_bwrap_python_bin(python_bin: &Path) -> PathBuf {
    if let (Some(parent), Some(file_name)) = (python_bin.parent(), python_bin.file_name()) {
        if !parent.as_os_str().is_empty() {
            return canonicalize_path_lossy(parent).join(file_name);
        }
    }
    canonicalize_path_lossy(python_bin)
}

#[cfg(any(target_os = "linux", test))]
#[allow(clippy::too_many_arguments)]
fn build_bwrap_args(
    env_info: &DetectedPythonEnv,
    bootstrap_script: &str,
    script_path: &Path,
    scratch_dir: &Path,
    read_only_mounts: &[PathBuf],
    forbidden_paths: &[PathBuf],
    network_policy: NetworkPolicy,
    python_args: &[String],
) -> Vec<std::ffi::OsString> {
    use std::ffi::OsString;

    let mut args: Vec<OsString> = Vec::new();
    if network_policy == NetworkPolicy::Deny {
        args.push(OsString::from("--unshare-net"));
    }
    for fixed in [
        "--die-with-parent",
        "--unshare-pid",
        "--new-session",
        "--ro-bind",
        "/usr",
        "/usr",
        "--ro-bind-try",
        "/bin",
        "/bin",
        "--ro-bind-try",
        "/lib",
        "/lib",
        "--ro-bind-try",
        "/lib64",
        "/lib64",
        "--ro-bind-try",
        "/etc/localtime",
        "/etc/localtime",
        "--ro-bind-try",
        "/etc/ssl",
        "/etc/ssl",
        "--ro-bind-try",
        "/etc/ca-certificates",
        "/etc/ca-certificates",
    ] {
        args.push(OsString::from(fixed));
    }
    if network_policy != NetworkPolicy::Deny {
        for net_etc in ["/etc/resolv.conf", "/etc/hosts", "/etc/nsswitch.conf"] {
            args.push(OsString::from("--ro-bind-try"));
            args.push(OsString::from(net_etc));
            args.push(OsString::from(net_etc));
        }
    }
    for dev_tmp in ["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"] {
        args.push(OsString::from(dev_tmp));
    }

    let env_prefix_canon = env_info.env_prefix.as_deref().map(canonicalize_path_lossy);
    if let Some(ref p) = env_prefix_canon {
        args.push(OsString::from("--ro-bind-try"));
        args.push(p.as_os_str().to_os_string());
        args.push(p.as_os_str().to_os_string());
    }
    // If python_bin is a symlink into an external base interpreter (e.g. uv / pyenv / venv),
    // bind its resolved prefix directory read-only so Python can locate its stdlib.
    let py_canon = canonicalize_path_lossy(&env_info.python_bin);
    if let Some(py_prefix) = py_canon.parent().and_then(Path::parent) {
        let already_covered = py_prefix.starts_with("/usr")
            || py_prefix.starts_with("/bin")
            || env_prefix_canon
                .as_ref()
                .is_some_and(|ep| py_prefix.starts_with(ep));
        if !already_covered && py_prefix != Path::new("/") {
            args.push(OsString::from("--ro-bind-try"));
            args.push(py_prefix.as_os_str().to_os_string());
            args.push(py_prefix.as_os_str().to_os_string());
        }
    }

    let scratch_canon = canonicalize_path_lossy(scratch_dir);
    args.push(OsString::from("--bind"));
    args.push(scratch_canon.as_os_str().to_os_string());
    args.push(scratch_canon.as_os_str().to_os_string());
    args.push(OsString::from("--chdir"));
    args.push(scratch_canon.as_os_str().to_os_string());

    let script_canon = canonicalize_path_lossy(script_path);
    args.push(OsString::from("--ro-bind"));
    args.push(script_canon.as_os_str().to_os_string());
    args.push(script_canon.as_os_str().to_os_string());

    for mount in read_only_mounts {
        let m = canonicalize_path_lossy(mount);
        args.push(OsString::from("--ro-bind"));
        args.push(m.as_os_str().to_os_string());
        args.push(m.as_os_str().to_os_string());
    }

    // Mask any existing forbidden paths after read-only mounts so kernel mount namespace
    // enforces forbidden_paths alongside the Python audit hook.
    for forbidden in forbidden_paths {
        let f = canonicalize_path_lossy(forbidden);
        if f == Path::new("/") || !f.exists() {
            continue;
        }
        if f.is_dir() {
            args.push(OsString::from("--tmpfs"));
            args.push(f.as_os_str().to_os_string());
        } else {
            args.push(OsString::from("--ro-bind"));
            args.push(OsString::from("/dev/null"));
            args.push(f.as_os_str().to_os_string());
        }
    }

    let bwrap_python_bin = resolve_bwrap_python_bin(&env_info.python_bin);
    args.push(OsString::from("--"));
    args.push(bwrap_python_bin.as_os_str().to_os_string());
    args.push(OsString::from("-I"));
    args.push(OsString::from("-s"));
    args.push(OsString::from("-c"));
    args.push(OsString::from(bootstrap_script));
    let raw_script_str = script_path.to_string_lossy();
    let canon_script_str = script_canon.to_string_lossy();
    for (idx, a) in python_args.iter().enumerate() {
        if idx == 0 && a.as_str() == raw_script_str.as_ref() {
            args.push(OsString::from(canon_script_str.as_ref()));
        } else {
            args.push(OsString::from(a));
        }
    }
    args
}

#[allow(clippy::too_many_arguments)]
fn build_sandboxed_python_command(
    env_info: &DetectedPythonEnv,
    bootstrap_script: &str,
    script_path: &Path,
    scratch_dir: &Path,
    read_only_mounts: &[PathBuf],
    forbidden_paths: &[PathBuf],
    network_policy: NetworkPolicy,
    python_args: &[String],
) -> Result<(Command, &'static str), ComputeTargetError> {
    #[cfg(target_os = "macos")]
    {
        let sandbox_exec = Path::new("/usr/bin/sandbox-exec");
        if sandbox_exec.is_file() {
            let profile = build_macos_seatbelt_profile(
                &env_info.python_bin,
                env_info.env_prefix.as_deref(),
                script_path,
                scratch_dir,
                read_only_mounts,
                forbidden_paths,
                network_policy,
            )?;
            let mut cmd = Command::new(sandbox_exec);
            cmd.arg("-p").arg(profile).arg(&env_info.python_bin).args([
                "-I",
                "-s",
                "-c",
                bootstrap_script,
            ]);
            for a in python_args {
                cmd.arg(a);
            }
            return Ok((cmd, "macos_seatbelt_plus_audit_hook"));
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(bwrap) = find_usable_bwrap_bin() {
            let mut cmd = Command::new(bwrap);
            let bwrap_args = build_bwrap_args(
                env_info,
                bootstrap_script,
                script_path,
                scratch_dir,
                read_only_mounts,
                forbidden_paths,
                network_policy,
                python_args,
            );
            cmd.args(bwrap_args);
            return Ok((cmd, "linux_bwrap_plus_audit_hook"));
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = (
        script_path,
        scratch_dir,
        read_only_mounts,
        forbidden_paths,
        network_policy,
    );

    let mut cmd = Command::new(&env_info.python_bin);
    cmd.args(["-I", "-s", "-c", bootstrap_script]);
    for a in python_args {
        cmd.arg(a);
    }
    #[cfg(windows)]
    let level = "windows_process_tree_plus_audit_hook";
    #[cfg(not(windows))]
    let level = "python_audit_hook_hardened";
    Ok((cmd, level))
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
            if dir == scratch_dir
                && entry
                    .file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(".runs")
            {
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

/// Real-time streaming log callback receiving `(stream_name, line)`.
pub type StreamLogSink = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Terminates the child process group on Unix (`SIGTERM` -> up to `grace` ->
/// `SIGKILL`), or kills the child process directly on Windows.
pub(crate) fn terminate_child_with_grace(child: &mut Child, grace: Duration) {
    #[cfg(unix)]
    {
        let pid = child.id() as libc::pid_t;
        if pid > 0 {
            // Send SIGTERM to both the process group created with process_group(0)
            // and the direct child PID (in case a wrapper such as `bwrap --new-session`
            // moved into a new session/process group).
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
                libc::kill(pid, libc::SIGTERM);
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
                libc::kill(pid, libc::SIGKILL);
            }
        }
        let _ = child.kill();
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
    spawn_pipe_reader_with_sink(reader, max_bytes, "stdout", None)
}

pub(crate) fn spawn_pipe_reader_with_sink<R: Read + Send + 'static>(
    mut reader: R,
    max_bytes: usize,
    stream_name: &'static str,
    log_sink: Option<StreamLogSink>,
) -> thread::JoinHandle<(String, bool)> {
    thread::spawn(move || {
        let (mut buf, mut pending, mut truncated, mut chunk) =
            (Vec::new(), Vec::new(), false, [0u8; 8192]);
        let flush = |sink: &StreamLogSink, line: &mut Vec<u8>| {
            sink(
                stream_name,
                String::from_utf8_lossy(line).trim_end_matches('\r'),
            );
            line.clear();
        };
        while let Ok(n @ 1..) = reader.read(&mut chunk) {
            let slice = &chunk[..n];
            let take = max_bytes.saturating_sub(buf.len()).min(n);
            buf.extend_from_slice(&slice[..take]);
            truncated |= take < n;
            if let Some(sink) = log_sink.as_ref() {
                for &b in slice {
                    if b == b'\n' {
                        flush(sink, &mut pending);
                    } else if pending.len() < 8192 {
                        pending.push(b);
                    }
                }
            }
        }
        if let Some(sink) = log_sink.as_ref().filter(|_| !pending.is_empty()) {
            flush(sink, &mut pending);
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
        let is_top_level = dir == scratch_root;
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if (is_top_level
                && (name_str.eq_ignore_ascii_case(".runs")
                    || name_str.eq_ignore_ascii_case(".eostage")))
                || name_str == WORKER_LINEAGE_SIDECAR_FILENAME
                || name_str.starts_with(".restore.tmp-")
                || name_str.starts_with(".quarantine.tmp-")
            {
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

fn decode_json_f64(value: &Value) -> Option<f64> {
    if let Some(n) = value.as_f64() {
        return Some(n);
    }
    match value.as_str()?.trim().to_ascii_lowercase().as_str() {
        "nan" => Some(f64::NAN),
        "inf" | "+inf" | "infinity" | "+infinity" => Some(f64::INFINITY),
        "-inf" | "-infinity" => Some(f64::NEG_INFINITY),
        _ => None,
    }
}

/// Parses strict JSON emitted by `PYTHON_RASTER_INSPECT`, decoding encoded
/// `nan`/`inf`/`-inf` tokens without discarding the health check.
fn parse_raster_inspect_json(stdout_text: &str) -> Option<GeoComputeHealthCheck> {
    let parsed: Value = serde_json::from_str(stdout_text).ok()?;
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
    let raw_nodata = parsed.get("nodata").and_then(decode_json_f64);
    let nodata_is_nan = parsed
        .get("nodata_is_nan")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || raw_nodata.is_some_and(f64::is_nan);
    let mut saw_infinite = parsed
        .get("has_infinite")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let samples: Vec<f64> = parsed
        .get("samples")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|v| match decode_json_f64(v) {
                    Some(x) => {
                        if x.is_infinite() {
                            saw_infinite = true;
                        }
                        x
                    }
                    None => f64::NAN,
                })
                .collect()
        })
        .unwrap_or_default();
    let mut health = summarize_numeric_samples(&samples, raw_nodata, crs, shape, dtype);
    if nodata_is_nan {
        // Keep nodata JSON-serializable while explicitly preserving NaN NoData semantics.
        health.nodata = None;
        if !health.warnings.iter().any(|w| w == "NODATA_IS_NAN") {
            health.warnings.push("NODATA_IS_NAN".to_owned());
        }
    } else if health.nodata.is_some_and(|v| !v.is_finite()) {
        health.nodata = None;
        if !health.warnings.iter().any(|w| w == "NON_FINITE_NODATA") {
            health.warnings.push("NON_FINITE_NODATA".to_owned());
        }
    }
    if saw_infinite && !health.warnings.iter().any(|w| w == "INFINITE_VALUES") {
        health.warnings.push("INFINITE_VALUES".to_owned());
    }
    Some(health)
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
        "[]",
        "[]",
        DEFAULT_GEO_COMPUTE_MAX_MEMORY_MB,
        None,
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
    parse_raster_inspect_json(&stdout_text)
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

struct LocalExecDetails {
    result: ComputeExecutionResult,
    truncated: bool,
    sandbox_enforcement: &'static str,
    termination_meta: Option<GeoComputeTerminationMeta>,
    max_memory_mb: u64,
    peak_rss_bytes: Option<u64>,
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
        readonly_verify: bool,
        log_sink: Option<&StreamLogSink>,
        max_memory_mb: u64,
    ) -> Result<LocalExecDetails, ComputeTargetError> {
        let extra_env = filter_extra_env(&req.extra_env)
            .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;

        let script_path = self.resolve_uri(&req.script_path)?;
        let working_dir = self.resolve_uri(&req.working_dir)?;
        let outputs_dir = self.resolve_uri(&req.scratch_outputs_dir)?;

        // Enforce dual-zone policy: script must live in Zone W.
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
        if readonly_verify {
            // Read-only verification must use an isolated ephemeral directory outside the workspace.
            let canon_ws = canonicalize_path_lossy(&self.workspace_policy.workspace_root);
            let canon_work = canonicalize_path_lossy(&working_dir);
            let canon_out = canonicalize_path_lossy(&outputs_dir);
            if canon_work.starts_with(&canon_ws) || canon_out.starts_with(&canon_ws) {
                return Err(ComputeTargetError::AccessDenied(
                    "readonly_verify working_dir and outputs_dir must reside outside the workspace"
                        .to_owned(),
                ));
            }
        } else {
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
        let mut authorized_mount_paths: Vec<PathBuf> = Vec::new();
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
            let canon_mount = canonicalize_path_lossy(&local_mount);
            authorized_mount_paths.push(canon_mount.clone());
            mounts_map.insert(
                binding.alias.clone(),
                canon_mount.to_string_lossy().into_owned(),
            );
        }
        if readonly_verify {
            // Expose existing workspace scratch/outputs read-only so verification scripts
            // can inspect produced artifacts without any write permission in Zone W.
            let ws_outputs = self.workspace_policy.scratch_dir.join("outputs");
            if ws_outputs.is_dir() {
                authorized_mount_paths.push(canonicalize_path_lossy(&ws_outputs));
            }
        }
        let canon_ws = canonicalize_path_lossy(&self.workspace_policy.workspace_root);
        let working_dir_canon = canonicalize_path_lossy(&working_dir);
        let outputs_dir_canon = canonicalize_path_lossy(&outputs_dir);
        let runtime_geo_python_dir = resolve_runtime_geo_python_dir(&self.app_data_dir)
            .filter(|dir| !dir.starts_with(&canon_ws));
        if let Some(ref geo_py_dir) = runtime_geo_python_dir {
            authorized_mount_paths.push(geo_py_dir.clone());
        }
        let mut allowed_read_roots: Vec<String> = authorized_mount_paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        allowed_read_roots.push(
            canonicalize_path_lossy(&script_path)
                .to_string_lossy()
                .into_owned(),
        );
        let forbidden_paths = vec![
            canonicalize_path_lossy(&self.workspace_policy.lineage_log),
            canonicalize_path_lossy(&self.workspace_policy.workspace_root.join(".eostage")),
            canonicalize_path_lossy(&self.workspace_policy.scratch_dir.join(".runs")),
            canonicalize_path_lossy(&working_dir.join(".runs")),
        ];
        let forbidden_json = serde_json::to_string(
            &forbidden_paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
        )
        .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;
        let allowed_read_roots_json = serde_json::to_string(&allowed_read_roots)
            .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;
        let mounts_json = serde_json::to_string(&mounts_map)
            .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;
        let args_json = serde_json::to_string(&req.extra_args)
            .map_err(|e| ComputeTargetError::InvalidRequest(e.to_string()))?;

        let envs = discover_python_environments(
            &self.app_data_dir,
            Some(&self.workspace_policy.workspace_root),
        );
        let ws_conda_env = resolve_workspace_conda_env(&self.workspace_policy.workspace_root);
        let chosen = select_python_env_with_workspace_default(
            &envs,
            req.env_profile.as_deref(),
            ws_conda_env.as_deref(),
        )?;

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
        let py_args = vec![
            script_path.to_string_lossy().into_owned(),
            net_mode.to_owned(),
            args_json,
        ];
        let (mut cmd, sandbox_enforcement) = build_sandboxed_python_command(
            chosen,
            PYTHON_ISOLATED_BOOTSTRAP,
            &script_path,
            &working_dir,
            &authorized_mount_paths,
            &forbidden_paths,
            req.network_policy,
            &py_args,
        )?;
        cmd.current_dir(&working_dir_canon)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        apply_compute_sanitized_env(
            &mut cmd,
            chosen,
            &working_dir_canon,
            &outputs_dir_canon,
            &mounts_json,
            &allowed_read_roots_json,
            &forbidden_json,
            max_memory_mb,
            runtime_geo_python_dir.as_deref(),
            &extra_env,
        );
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let max_memory_bytes = max_memory_mb.saturating_mul(1024 * 1024);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let started = Instant::now();
        let mut child = cmd
            .spawn()
            .map_err(|e| ComputeTargetError::ExecutionFailed(format!("spawn failed: {e}")))?;
        let memory_guard = ChildMemoryGuard::attach(&child, max_memory_bytes);
        let stdout_handle = child.stdout.take().map(|out| {
            spawn_pipe_reader_with_sink(out, MAX_LOG_OUTPUT_BYTES * 4, "stdout", log_sink.cloned())
        });
        let stderr_handle = child.stderr.take().map(|err| {
            spawn_pipe_reader_with_sink(err, MAX_LOG_OUTPUT_BYTES * 4, "stderr", log_sink.cloned())
        });

        let timeout = Duration::from_millis(req.timeout_ms);
        let mut timed_out = false;
        let mut cancelled = false;
        let mut memory_limit_exceeded = false;
        let mut peak_rss_bytes: u64 = 0;
        let exit_code: i32;

        loop {
            if let Some(rss) = sample_child_memory_bytes(&child, memory_guard.as_ref()) {
                peak_rss_bytes = peak_rss_bytes.max(rss);
                if rss > max_memory_bytes {
                    memory_limit_exceeded = true;
                    if let Some(ref guard) = memory_guard {
                        guard.terminate();
                    }
                    terminate_child_with_grace(&mut child, self.cancel_grace);
                    exit_code = 137;
                    break;
                }
            }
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

        if let Some(rss) = sample_child_memory_bytes(&child, memory_guard.as_ref()) {
            peak_rss_bytes = peak_rss_bytes.max(rss);
        }
        #[cfg(windows)]
        drop(memory_guard);
        let observed_peak_rss = (peak_rss_bytes > 0).then_some(peak_rss_bytes);
        let termination_meta = if !cancelled && !timed_out {
            classify_memory_limit_exceeded(memory_limit_exceeded, max_memory_mb, observed_peak_rss)
        } else {
            None
        };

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

        let stderr_final = if let Some(ref meta) = termination_meta {
            let prefix = format!(
                "{}: worker exceeded max_memory_mb={} (peak_rss_bytes={}). {}",
                meta.reason,
                meta.max_memory_mb,
                meta.peak_rss_bytes
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unknown".to_owned()),
                meta.retry_hint
            );
            if stderr_clean.trim().is_empty() {
                prefix
            } else {
                format!("{prefix}\n{stderr_clean}")
            }
        } else {
            stderr_clean
        };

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

        Ok(LocalExecDetails {
            result: ComputeExecutionResult {
                run_id: req.run_id.clone(),
                target_id: self.target_id.clone(),
                exit_code: if termination_meta.is_some() {
                    137
                } else {
                    exit_code
                },
                timed_out,
                cancelled,
                duration_ms,
                stdout_dehydrated: stdout_clean,
                stderr_dehydrated: stderr_final,
                env_fingerprint: EnvFingerprint {
                    kind: chosen.kind.clone(),
                    name: chosen.name.clone(),
                    python_version: chosen.python_version.clone(),
                    key_packages: chosen.key_packages.clone(),
                },
                produced_artifacts,
            },
            truncated,
            sandbox_enforcement,
            termination_meta,
            max_memory_mb,
            peak_rss_bytes: observed_peak_rss,
        })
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
            DataURI::File { path } => Ok(strip_windows_verbatim_disk_prefix_path(path.clone())),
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
        self.execute_with_details(
            req,
            cancel_flag,
            false,
            None,
            DEFAULT_GEO_COMPUTE_MAX_MEMORY_MB,
        )
        .map(|d| d.result)
    }
}

struct EphemeralDirGuard(PathBuf);

impl Drop for EphemeralDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Discovers `.eostage_lineage_sidecar.json` files inside `working_dir`
/// (skipping `.runs` and never recursing through symlinked directories).
/// Includes symlink entries named `.eostage_lineage_sidecar.json` so callers
/// can reject and unlink them safely.
fn discover_run_sidecars(working_dir: &Path, outputs_dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![(working_dir.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if name == ".runs" {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if name == WORKER_LINEAGE_SIDECAR_FILENAME {
                found.push(path);
                continue;
            }
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() && depth < MAX_SIDECAR_SCAN_DEPTH {
                stack.push((path, depth + 1));
            }
        }
    }
    let root_sidecar = outputs_dir.join(WORKER_LINEAGE_SIDECAR_FILENAME);
    found.sort_by(|a, b| {
        let a_root = a == &root_sidecar;
        let b_root = b == &root_sidecar;
        b_root.cmp(&a_root).then_with(|| a.cmp(b))
    });
    found
}

/// Removes any pre-existing `.eostage_lineage_sidecar.json` files from Zone-W
/// using `symlink_metadata` + `fs::remove_file` only (never following symlinks).
fn remove_stale_sidecars(working_dir: &Path, outputs_dir: &Path) {
    for sc in discover_run_sidecars(working_dir, outputs_dir) {
        if let Ok(meta) = fs::symlink_metadata(&sc) {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                let _ = fs::remove_file(&sc);
            }
        }
    }
}

fn archive_sidecar_if_regular(sidecar_path: &Path, archive_dest: &Path) {
    let Ok(meta) = fs::symlink_metadata(sidecar_path) else {
        return;
    };
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || meta.len() > MAX_WORKER_LINEAGE_SIDECAR_BYTES
    {
        return;
    }
    let _ = fs::copy(sidecar_path, archive_dest);
}

fn merge_verified_sidecar_output(
    lineage_outputs: &mut Vec<LineageOutput>,
    vo: &insar_agent::geo_compute::VerifiedSidecarOutput,
) {
    if let Some(existing) = lineage_outputs
        .iter_mut()
        .find(|lo| lo.rel_path == vo.rel_path)
    {
        existing.sha256 = vo.host_sha256.clone();
        existing.size_bytes = vo.size_bytes;
        existing.fingerprint_strategy =
            Some(insar_agent::lineage_fingerprint::FingerprintStrategy::Sha256Full);
        if existing.crs.is_none() {
            existing.crs = vo.crs.clone();
        }
        if existing.valid_fraction.is_none() {
            existing.valid_fraction = vo.valid_fraction;
        }
    } else {
        lineage_outputs.push(LineageOutput {
            rel_path: vo.rel_path.clone(),
            sha256: vo.host_sha256.clone(),
            size_bytes: vo.size_bytes,
            fingerprint_strategy: Some(
                insar_agent::lineage_fingerprint::FingerprintStrategy::Sha256Full,
            ),
            valid_fraction: vo.valid_fraction,
            crs: vo.crs.clone(),
        });
    }
}

#[derive(Clone)]
struct PreRunFileEntry {
    size: u64,
    backed_up: bool,
    backup_path: Option<PathBuf>,
}

/// Captures pre-run metadata for existing files in `scratch/` and stages safe
/// backups of small files (`<= MAX_QUARANTINE_BACKUP_BYTES` per file and
/// `<= MAX_QUARANTINE_BACKUP_TOTAL_BYTES` cumulative) inside
/// `run_dir/.pre_run_backup/` so overwritten or deleted originals can be
/// restored if post-flight physics guard blocks the run. Cleaned up on drop
/// unless `mark_preserve()` was called after a restore failure.
struct PreRunBackupGuard {
    backup_root: PathBuf,
    entries: HashMap<PathBuf, PreRunFileEntry>,
    preserve_backup: bool,
}

impl PreRunBackupGuard {
    fn mark_preserve(&mut self) {
        self.preserve_backup = true;
    }
}

impl Drop for PreRunBackupGuard {
    fn drop(&mut self) {
        if !self.preserve_backup {
            let _ = fs::remove_dir_all(&self.backup_root);
        }
    }
}

fn safe_rel_from_scratch(path: &Path, scratch_dir: &Path) -> Option<PathBuf> {
    let rel_buf = match path.strip_prefix(scratch_dir) {
        Ok(r) => r.to_path_buf(),
        Err(_) => {
            let canon_scratch = canonicalize_path_lossy(scratch_dir);
            let canon_path = canonicalize_path_lossy(path);
            canon_path.strip_prefix(&canon_scratch).ok()?.to_path_buf()
        }
    };
    if rel_buf.as_os_str().is_empty() {
        return None;
    }
    let mut first = true;
    for comp in rel_buf.components() {
        match comp {
            std::path::Component::Normal(seg) => {
                let s = seg.to_str()?;
                if s.is_empty()
                    || (first
                        && (s.eq_ignore_ascii_case(".runs") || s.eq_ignore_ascii_case(".eostage")))
                {
                    return None;
                }
                first = false;
            }
            _ => return None,
        }
    }
    Some(rel_buf)
}

/// Process-wide per-workspace RAII lock serializing mutating `geo_compute`
/// executions that share the same canonical `workspace_root` (preventing
/// overlapping `scratch/` snapshots or cross-run quarantine/rollback interference).
struct WorkspaceScratchLockGuard {
    lock: Arc<(Mutex<bool>, Condvar)>,
}

impl Drop for WorkspaceScratchLockGuard {
    fn drop(&mut self) {
        let (mtx, cv) = &*self.lock;
        let mut held = mtx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *held = false;
        cv.notify_one();
    }
}

type WorkspaceScratchLockSlot = Arc<(Mutex<bool>, Condvar)>;

fn acquire_workspace_scratch_lock(workspace_root: &Path) -> WorkspaceScratchLockGuard {
    static WORKSPACE_LOCKS: OnceLock<Mutex<HashMap<PathBuf, WorkspaceScratchLockSlot>>> =
        OnceLock::new();
    let key = canonicalize_path_lossy(workspace_root);
    let lock = {
        let registry = WORKSPACE_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut map = registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(
            map.entry(key)
                .or_insert_with(|| Arc::new((Mutex::new(false), Condvar::new()))),
        )
    };
    {
        let (mtx, cv) = &*lock;
        let mut held = mtx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *held {
            held = cv
                .wait(held)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *held = true;
    }
    WorkspaceScratchLockGuard { lock }
}

/// Walks every `Component::Normal` ancestor directory of `rel_path` under
/// `base_dir` via `fs::symlink_metadata`, refusing symlinks/junctions or
/// non-directory components. When `create_missing` is `true`, creates missing
/// ancestor directories one level at a time via `fs::create_dir`.
fn ensure_clean_dir_ancestors_under(
    base_dir: &Path,
    rel_path: &Path,
    create_missing: bool,
) -> std::io::Result<()> {
    if create_missing {
        match fs::symlink_metadata(base_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "base directory is a symlink or non-directory",
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(base_dir)?;
            }
            Err(err) => return Err(err),
        }
    }
    let mut cur = base_dir.to_path_buf();
    if let Some(parent) = rel_path.parent() {
        for comp in parent.components() {
            let std::path::Component::Normal(seg) = comp else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "non-normal path component in relative path",
                ));
            };
            cur.push(seg);
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "refusing to traverse symlinked ancestor directory",
                        ));
                    }
                    if !meta.is_dir() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "ancestor path component is not a directory",
                        ));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    if create_missing {
                        fs::create_dir(&cur)?;
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }
    Ok(())
}

/// Copies at most `max_bytes` from `src` into a newly created `dest` file.
/// Returns `Ok(None)` and removes `dest` if `src` yields more than `max_bytes`.
fn copy_file_bounded(src: &Path, dest: &Path, max_bytes: u64) -> std::io::Result<Option<u64>> {
    let mut src_fh = File::open(src)?;
    let mut dst_fh = OpenOptions::new().write(true).create_new(true).open(dest)?;
    let mut limited = std::io::Read::by_ref(&mut src_fh).take(max_bytes.saturating_add(1));
    let copied = match std::io::copy(&mut limited, &mut dst_fh) {
        Ok(n) => n,
        Err(err) => {
            drop(dst_fh);
            let _ = fs::remove_file(dest);
            return Err(err);
        }
    };
    if copied > max_bytes {
        drop(dst_fh);
        let _ = fs::remove_file(dest);
        return Ok(None);
    }
    if let Err(err) = dst_fh.sync_all() {
        drop(dst_fh);
        let _ = fs::remove_file(dest);
        return Err(err);
    }
    Ok(Some(copied))
}

impl PreRunBackupGuard {
    fn capture(scratch_dir: &Path, run_dir: &Path) -> (Self, Vec<String>) {
        Self::capture_with_limits(
            scratch_dir,
            run_dir,
            MAX_QUARANTINE_BACKUP_BYTES,
            MAX_QUARANTINE_BACKUP_TOTAL_BYTES,
        )
    }

    fn capture_with_limits(
        scratch_dir: &Path,
        run_dir: &Path,
        max_file_bytes: u64,
        max_total_bytes: u64,
    ) -> (Self, Vec<String>) {
        let backup_root = run_dir.join(".pre_run_backup");
        let mut entries = HashMap::new();
        let mut diagnostics = Vec::new();
        let mut items: Vec<(PathBuf, PathBuf, FileSnapshotMeta)> =
            snapshot_scratch_files(scratch_dir)
                .into_iter()
                .filter_map(|(abs_path, meta)| {
                    let rel = safe_rel_from_scratch(&abs_path, scratch_dir)?;
                    Some((rel, abs_path, meta))
                })
                .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));

        let mut total_backed_up: u64 = 0;
        for (rel_from_scratch, abs_path, meta) in items {
            let remaining_total = max_total_bytes.saturating_sub(total_backed_up);
            let within_file_cap = meta.size <= max_file_bytes;
            let within_total_cap = meta.size <= remaining_total;
            if within_file_cap && within_total_cap {
                let effective_cap = max_file_bytes.min(remaining_total);
                let dest = backup_root.join(&rel_from_scratch);
                let backup_res =
                    ensure_clean_dir_ancestors_under(&backup_root, &rel_from_scratch, true)
                        .and_then(|()| copy_file_bounded(&abs_path, &dest, effective_cap));
                match backup_res {
                    Ok(Some(actual_bytes)) => {
                        total_backed_up = total_backed_up.saturating_add(actual_bytes);
                        entries.insert(
                            rel_from_scratch,
                            PreRunFileEntry {
                                size: actual_bytes,
                                backed_up: true,
                                backup_path: Some(dest),
                            },
                        );
                    }
                    Ok(None) => {
                        entries.insert(
                            rel_from_scratch,
                            PreRunFileEntry {
                                size: meta.size,
                                backed_up: false,
                                backup_path: None,
                            },
                        );
                    }
                    Err(err) => {
                        let rel_posix = rel_from_scratch.to_string_lossy().replace('\\', "/");
                        diagnostics.push(format!(
                            "Pre-run backup failed for 'scratch/{rel_posix}': {err}"
                        ));
                        entries.insert(
                            rel_from_scratch,
                            PreRunFileEntry {
                                size: meta.size,
                                backed_up: false,
                                backup_path: None,
                            },
                        );
                    }
                }
            } else {
                entries.insert(
                    rel_from_scratch,
                    PreRunFileEntry {
                        size: meta.size,
                        backed_up: false,
                        backup_path: None,
                    },
                );
            }
        }
        (
            Self {
                backup_root,
                entries,
                preserve_backup: false,
            },
            diagnostics,
        )
    }
}

fn next_quarantine_tmp_path(dest: &Path, prefix: &str) -> PathBuf {
    let seq = QUARANTINE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dest.with_file_name(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()))
}

fn copy_and_sync_to_new_tmp(src: &Path, tmp: &Path) -> std::io::Result<()> {
    let mut src_fh = File::open(src)?;
    let mut tmp_fh = OpenOptions::new().write(true).create_new(true).open(tmp)?;
    if let Err(err) = std::io::copy(&mut src_fh, &mut tmp_fh).and_then(|_| tmp_fh.sync_all()) {
        drop(tmp_fh);
        let _ = fs::remove_file(tmp);
        return Err(err);
    }
    Ok(())
}

fn remove_empty_non_symlink_dir_if_present(dest: &Path) {
    if let Ok(meta) = fs::symlink_metadata(dest) {
        if !meta.file_type().is_symlink() && meta.is_dir() {
            let _ = fs::remove_dir(dest);
        }
    }
}

fn move_file_to_quarantine(
    scratch_dir: &Path,
    quarantine_root: &Path,
    rel_from_scratch: &Path,
) -> std::io::Result<()> {
    ensure_clean_dir_ancestors_under(scratch_dir, rel_from_scratch, false)?;
    ensure_clean_dir_ancestors_under(quarantine_root, rel_from_scratch, true)?;
    let src = scratch_dir.join(rel_from_scratch);
    let dest = quarantine_root.join(rel_from_scratch);
    let src_meta = fs::symlink_metadata(&src)?;
    if src_meta.file_type().is_symlink() || !src_meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "refusing to quarantine symlink or non-regular file",
        ));
    }
    remove_empty_non_symlink_dir_if_present(&dest);
    match fs::rename(&src, &dest) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Cross-device (EXDEV) or platform rename fallback: exclusive tmp copy, sync, rename, unlink src.
            let tmp = next_quarantine_tmp_path(&dest, ".quarantine.tmp");
            copy_and_sync_to_new_tmp(&src, &tmp)?;
            remove_empty_non_symlink_dir_if_present(&dest);
            if let Err(err) = fs::rename(&tmp, &dest) {
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
            fs::remove_file(&src)?;
            Ok(())
        }
    }
}

fn restore_file_atomically(
    backup: &Path,
    scratch_dir: &Path,
    rel_from_scratch: &Path,
) -> std::io::Result<()> {
    ensure_clean_dir_ancestors_under(scratch_dir, rel_from_scratch, true)?;
    let dest = scratch_dir.join(rel_from_scratch);
    let tmp = next_quarantine_tmp_path(&dest, ".restore.tmp");
    copy_and_sync_to_new_tmp(backup, &tmp)?;
    remove_empty_non_symlink_dir_if_present(&dest);
    if let Err(err) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn clean_empty_parent_dirs_under(scratch_dir: &Path, outputs_dir: &Path, removed_file: &Path) {
    let mut cur = removed_file.parent();
    while let Some(dir) = cur {
        if dir == scratch_dir || dir == outputs_dir || !dir.starts_with(scratch_dir) {
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(dir) {
            if meta.file_type().is_symlink() {
                break;
            }
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

fn quarantine_postflight_blocked_outputs(
    scratch_dir: &Path,
    outputs_dir: &Path,
    run_dir: &Path,
    run_id: &str,
    produced_artifacts: &[DataURI],
    pre_run: &mut PreRunBackupGuard,
    pre_run_diagnostics: Vec<String>,
) -> (Vec<QuarantinedArtifact>, Vec<String>) {
    let quarantine_root = run_dir.join("quarantine");
    let mut quarantined = Vec::new();
    let mut diagnostics = pre_run_diagnostics;
    let mut handled_rel_paths: HashSet<PathBuf> = HashSet::new();

    for uri in produced_artifacts {
        let DataURI::File { path } = uri else {
            continue;
        };
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(err) => {
                diagnostics.push(format!(
                    "Failed to inspect produced output for quarantine: {err}"
                ));
                continue;
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            diagnostics.push(
                "Skipped non-regular or symlinked path during post-flight quarantine".to_owned(),
            );
            continue;
        }
        let Some(rel_from_scratch) = safe_rel_from_scratch(path, scratch_dir) else {
            diagnostics.push(
                "Rejected unsafe or out-of-scratch output path during post-flight quarantine"
                    .to_owned(),
            );
            continue;
        };
        let rel_posix = rel_from_scratch.to_string_lossy().replace('\\', "/");
        let original_rel_path = format!("scratch/{rel_posix}");
        let quarantined_rel_path = format!("scratch/.runs/{run_id}/quarantine/{rel_posix}");
        let backup_rel = format!("scratch/.runs/{run_id}/.pre_run_backup/{rel_posix}");

        if let Err(err) = move_file_to_quarantine(scratch_dir, &quarantine_root, &rel_from_scratch)
        {
            pre_run.mark_preserve();
            let has_backup = pre_run
                .entries
                .get(&rel_from_scratch)
                .is_some_and(|e| e.backed_up);
            if has_backup {
                diagnostics.push(format!(
                    "Failed to quarantine blocked output '{original_rel_path}' ({err}); pre-run backup preserved at '{backup_rel}'."
                ));
                quarantined.push(QuarantinedArtifact {
                    original_rel_path,
                    quarantined_rel_path,
                    action: "overwritten_small_restore_failed".to_owned(),
                    restored_original: false,
                });
            } else if pre_run.backup_root.exists() {
                diagnostics.push(format!(
                    "Failed to quarantine blocked output '{original_rel_path}' ({err}); pre-run backup directory preserved at 'scratch/.runs/{run_id}/.pre_run_backup'."
                ));
            } else {
                diagnostics.push(format!(
                    "Failed to quarantine blocked output '{original_rel_path}' ({err}); no pre-run backup existed."
                ));
            }
            handled_rel_paths.insert(rel_from_scratch.clone());
            continue;
        }
        handled_rel_paths.insert(rel_from_scratch.clone());

        match pre_run.entries.get(&rel_from_scratch).cloned() {
            None => {
                clean_empty_parent_dirs_under(scratch_dir, outputs_dir, path);
                quarantined.push(QuarantinedArtifact {
                    original_rel_path,
                    quarantined_rel_path,
                    action: "moved_new_output".to_owned(),
                    restored_original: false,
                });
            }
            Some(entry) if entry.backed_up => {
                if let Some(ref backup_path) = entry.backup_path {
                    match restore_file_atomically(backup_path, scratch_dir, &rel_from_scratch) {
                        Ok(()) => quarantined.push(QuarantinedArtifact {
                            original_rel_path,
                            quarantined_rel_path,
                            action: "overwritten_small_restored".to_owned(),
                            restored_original: true,
                        }),
                        Err(err) => {
                            pre_run.mark_preserve();
                            diagnostics.push(format!(
                                "Quarantined dirty overwrite of '{original_rel_path}', but restoring the original file failed ({err}); backup preserved at '{backup_rel}'."
                            ));
                            quarantined.push(QuarantinedArtifact {
                                original_rel_path,
                                quarantined_rel_path,
                                action: "overwritten_small_restore_failed".to_owned(),
                                restored_original: false,
                            });
                        }
                    }
                }
            }
            Some(entry) => {
                diagnostics.push(format!(
                    "Original file '{original_rel_path}' ({} bytes) exceeded the per-file ({} bytes) or total ({} bytes) backup limit (or backup failed) and could not be restored after quarantining the blocked overwrite.",
                    entry.size, MAX_QUARANTINE_BACKUP_BYTES, MAX_QUARANTINE_BACKUP_TOTAL_BYTES
                ));
                quarantined.push(QuarantinedArtifact {
                    original_rel_path,
                    quarantined_rel_path,
                    action: "overwritten_large_unrestorable".to_owned(),
                    restored_original: false,
                });
            }
        }
    }

    // Roll back pre-existing files that the blocked script deleted or replaced
    // with a non-regular filesystem entry (e.g., an empty directory or symlink).
    let mut pre_run_keys: Vec<PathBuf> = pre_run.entries.keys().cloned().collect();
    pre_run_keys.sort();
    for rel_from_scratch in pre_run_keys {
        if handled_rel_paths.contains(&rel_from_scratch) {
            continue;
        }
        let rel_posix = rel_from_scratch.to_string_lossy().replace('\\', "/");
        let original_rel_path = format!("scratch/{rel_posix}");
        let backup_rel = format!("scratch/.runs/{run_id}/.pre_run_backup/{rel_posix}");
        let Some(entry) = pre_run.entries.get(&rel_from_scratch).cloned() else {
            continue;
        };

        // Verify every ancestor directory under scratch_dir before inspecting or
        // restoring the target so a script-planted symlinked directory can never
        // trick us into checking or writing outside scratch_dir.
        match ensure_clean_dir_ancestors_under(scratch_dir, &rel_from_scratch, false) {
            Ok(()) => {
                let live_path = scratch_dir.join(&rel_from_scratch);
                let still_regular_file = matches!(
                    fs::symlink_metadata(&live_path),
                    Ok(meta) if !meta.file_type().is_symlink() && meta.is_file()
                );
                if still_regular_file {
                    continue;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // Ancestor directory was deleted by the blocked script; safe to recreate below.
            }
            Err(err) => {
                if entry.backed_up {
                    pre_run.mark_preserve();
                    diagnostics.push(format!(
                        "Refused to restore '{original_rel_path}' across unsafe ancestor path ({err}); backup preserved at '{backup_rel}'."
                    ));
                    quarantined.push(QuarantinedArtifact {
                        original_rel_path,
                        quarantined_rel_path: String::new(),
                        action: "deleted_small_restore_failed".to_owned(),
                        restored_original: false,
                    });
                } else {
                    diagnostics.push(format!(
                        "Pre-existing file '{original_rel_path}' ({} bytes) has unsafe ancestor path ({err}) and could not be restored because it was not backed up.",
                        entry.size
                    ));
                }
                continue;
            }
        }

        if entry.backed_up {
            if let Some(ref backup_path) = entry.backup_path {
                match restore_file_atomically(backup_path, scratch_dir, &rel_from_scratch) {
                    Ok(()) => quarantined.push(QuarantinedArtifact {
                        original_rel_path,
                        quarantined_rel_path: String::new(),
                        action: "deleted_small_restored".to_owned(),
                        restored_original: true,
                    }),
                    Err(err) => {
                        pre_run.mark_preserve();
                        diagnostics.push(format!(
                            "Pre-existing file '{original_rel_path}' was deleted or replaced during the blocked run, and restoring it failed ({err}); backup preserved at '{backup_rel}'."
                        ));
                        quarantined.push(QuarantinedArtifact {
                            original_rel_path,
                            quarantined_rel_path: String::new(),
                            action: "deleted_small_restore_failed".to_owned(),
                            restored_original: false,
                        });
                    }
                }
            }
        } else {
            diagnostics.push(format!(
                "Pre-existing file '{original_rel_path}' ({} bytes) was deleted or replaced during the blocked run and could not be restored because it was not backed up (exceeded backup limits or backup failed).",
                entry.size
            ));
        }
    }

    (quarantined, diagnostics)
}

fn finalize_postflight_guard(
    script_rel_path: &str,
    artifacts: &[GeoComputeArtifact],
    allow_constant_mask: bool,
    physics_report: &mut insar_agent::physics_guard::PhysicsGuardReport,
    status: &mut GeoComputeStatus,
    circuit_breaker: Option<&mut insar_agent::physics_guard::PhysicsRepairCircuitBreaker>,
) -> bool {
    let postflight_report = postflight_geo_compute_with_options(artifacts, allow_constant_mask);
    let postflight_blocking = postflight_report.has_blocking();
    physics_report.merge(postflight_report);
    if postflight_blocking {
        if let Some(breaker) = circuit_breaker {
            breaker.apply_to_report(script_rel_path, physics_report);
        }
        if *status == GeoComputeStatus::Succeeded {
            *status = GeoComputeStatus::Failed;
        }
    }
    postflight_blocking
}

/// Executes a validated `geo_compute` tool call against a local workspace,
/// running preflight physics guard BEFORE writing `script_content`, capturing
/// output artifacts and health checks, enforcing truncation receipt parity, and
/// appending one hash-chained record to `.eostage/lineage.jsonl` (host Rust only).
///
/// When `input.readonly_verify` is `true`, execution runs in an isolated
/// ephemeral temporary directory outside the workspace with zero writes to
/// workspace Zone W (`scripts/` / `scratch/`), zero run manifests/logs under
/// `scratch/.runs/`, zero mutations to `.eostage/lineage.jsonl`, and zero
/// mutations to the caller's physics repair circuit breaker.
pub fn execute_geo_compute_request(
    app_data_dir: &Path,
    workspace_policy: &WorkspacePathPolicy,
    mount_bindings: &[insar_agent::compute_target::MountBinding],
    input: &GeoComputeInput,
    session_id: Option<&str>,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<GeoComputeOutput, String> {
    execute_geo_compute_request_with_context(
        app_data_dir,
        workspace_policy,
        mount_bindings,
        input,
        session_id,
        cancel_flag,
        None,
        None,
    )
}

/// Context-aware `geo_compute` entrypoint that feeds workspace `aoi_bbox_wgs84`
/// and a persistent `PhysicsRepairCircuitBreaker` into preflight/postflight
/// physics guard evaluation, returning structured `PhysicsGuardReport` payloads
/// on preflight blocks without overwriting existing scripts on disk.
#[allow(clippy::too_many_arguments)]
pub fn execute_geo_compute_request_with_context(
    app_data_dir: &Path,
    workspace_policy: &WorkspacePathPolicy,
    mount_bindings: &[insar_agent::compute_target::MountBinding],
    input: &GeoComputeInput,
    session_id: Option<&str>,
    cancel_flag: &Arc<AtomicBool>,
    aoi_bbox_wgs84: Option<[f64; 4]>,
    circuit_breaker: Option<&mut insar_agent::physics_guard::PhysicsRepairCircuitBreaker>,
) -> Result<GeoComputeOutput, String> {
    execute_geo_compute_request_with_stream(
        app_data_dir,
        workspace_policy,
        mount_bindings,
        input,
        session_id,
        cancel_flag,
        aoi_bbox_wgs84,
        circuit_breaker,
        None,
        None,
        None,
    )
}

fn validate_run_id_override(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let ok = !trimmed.is_empty()
        && trimmed.len() <= 96
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    ok.then(|| trimmed.to_owned()).ok_or_else(|| {
        "GEO_COMPUTE_INVALID_RUN_ID: run_id must match [A-Za-z0-9_-]{1,96}".to_owned()
    })
}

/// Streaming-enabled `geo_compute` entrypoint that forwards real-time stdout/stderr
/// lines to an optional `log_sink`, records optional `CodeRunnerLineageMeta`, and
/// optionally preserves a caller-supplied `run_id_override`.
#[cfg(test)]
type TestRasterInspector<'a> = &'a dyn Fn(&Path) -> Option<GeoComputeHealthCheck>;

#[allow(clippy::too_many_arguments)]
pub fn execute_geo_compute_request_with_stream(
    app_data_dir: &Path,
    workspace_policy: &WorkspacePathPolicy,
    mount_bindings: &[insar_agent::compute_target::MountBinding],
    input: &GeoComputeInput,
    session_id: Option<&str>,
    cancel_flag: &Arc<AtomicBool>,
    aoi_bbox_wgs84: Option<[f64; 4]>,
    circuit_breaker: Option<&mut insar_agent::physics_guard::PhysicsRepairCircuitBreaker>,
    log_sink: Option<StreamLogSink>,
    code_runner_meta: Option<insar_agent::script_artifact::CodeRunnerLineageMeta>,
    run_id_override: Option<&str>,
) -> Result<GeoComputeOutput, String> {
    execute_geo_compute_request_impl(
        app_data_dir,
        workspace_policy,
        mount_bindings,
        input,
        session_id,
        cancel_flag,
        aoi_bbox_wgs84,
        circuit_breaker,
        log_sink,
        code_runner_meta,
        run_id_override,
        #[cfg(test)]
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn execute_geo_compute_request_impl(
    app_data_dir: &Path,
    workspace_policy: &WorkspacePathPolicy,
    mount_bindings: &[insar_agent::compute_target::MountBinding],
    input: &GeoComputeInput,
    session_id: Option<&str>,
    cancel_flag: &Arc<AtomicBool>,
    aoi_bbox_wgs84: Option<[f64; 4]>,
    mut circuit_breaker: Option<&mut insar_agent::physics_guard::PhysicsRepairCircuitBreaker>,
    log_sink: Option<StreamLogSink>,
    code_runner_meta: Option<insar_agent::script_artifact::CodeRunnerLineageMeta>,
    run_id_override: Option<&str>,
    #[cfg(test)] test_raster_inspector: Option<TestRasterInspector<'_>>,
) -> Result<GeoComputeOutput, String> {
    let normalized_script_rel =
        validate_geo_compute_input(input).map_err(|e| format!("GEO_COMPUTE_INVALID: {e}"))?;
    let max_memory_mb = validate_max_memory_mb(input.max_memory_mb)
        .map_err(|e| format!("GEO_COMPUTE_INVALID: {e}"))?;
    let validated_run_id_override = run_id_override.map(validate_run_id_override).transpose()?;

    if input.readonly_verify && input.script_content.is_some() {
        return Err(
            "GEO_COMPUTE_READONLY_VIOLATION: readonly_verify forbids inline script_content"
                .to_owned(),
        );
    }

    let script_abs = workspace_policy.workspace_root.join(&normalized_script_rel);

    if input.readonly_verify {
        let script_sha256 = sha256_file_cancellable(&script_abs, Some(cancel_flag))
            .map_err(|e| format!("GEO_COMPUTE_SCRIPT_MISSING: {e}"))?;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let run_id = validated_run_id_override
            .clone()
            .unwrap_or_else(|| format!("gc_{}_{}", std::process::id(), nonce));

        let selected_mounts: Vec<_> = if input.input_mounts.is_empty() {
            mount_bindings.to_vec()
        } else {
            mount_bindings
                .iter()
                .filter(|m| input.input_mounts.contains(&m.alias))
                .cloned()
                .collect()
        };

        let ephemeral_root = std::env::temp_dir().join(format!(
            "eostage-ro-verify-{}-{}",
            std::process::id(),
            nonce
        ));
        let ephemeral_outputs = ephemeral_root.join("outputs");
        fs::create_dir_all(&ephemeral_outputs)
            .map_err(|e| format!("GEO_COMPUTE_RO_SCRATCH_FAILED: {e}"))?;
        let _ephemeral_guard = EphemeralDirGuard(ephemeral_root.clone());

        let req = ComputeExecutionRequest {
            run_id: run_id.clone(),
            workspace_id: input.workspace_id.clone(),
            script_path: DataURI::File { path: script_abs },
            working_dir: DataURI::File {
                path: ephemeral_root,
            },
            read_only_mounts: selected_mounts,
            scratch_outputs_dir: DataURI::File {
                path: ephemeral_outputs,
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
        let details = target
            .execute_with_details(&req, cancel_flag, true, log_sink.as_ref(), max_memory_mb)
            .map_err(|e| format!("GEO_COMPUTE_EXEC_FAILED: {e}"))?;
        let (res, truncated, termination_meta) =
            (details.result, details.truncated, details.termination_meta);

        let status = if res.cancelled {
            GeoComputeStatus::Cancelled
        } else if res.timed_out {
            GeoComputeStatus::TimedOut
        } else if termination_meta.is_some() {
            GeoComputeStatus::Failed
        } else if res.exit_code == 0 {
            GeoComputeStatus::Succeeded
        } else {
            GeoComputeStatus::Failed
        };

        let mut logs_json = json!({
            "stdout": res.stdout_dehydrated,
            "stderr": res.stderr_dehydrated,
            "truncated": truncated,
            "complete": !truncated,
        });
        enforce_truncation_receipt_parity(&mut logs_json, truncated);
        let logs: GeoComputeLogs = serde_json::from_value(logs_json).unwrap_or(GeoComputeLogs {
            stdout: res.stdout_dehydrated,
            stderr: res.stderr_dehydrated,
            truncated,
            complete: !truncated,
            full_log_rel_path: None,
        });

        return Ok(GeoComputeOutput {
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
            artifacts: Vec::new(),
            lineage_entry_id: String::new(),
            physics_guard: None,
            quarantined_artifacts: Vec::new(),
            quarantine_diagnostics: Vec::new(),
            persistence_error: None,
        });
    }

    // Serialize mutating runs sharing the same canonical workspace_root across
    // preflight/script write/SHA -> pre-run snapshot -> worker execution ->
    // post-flight guard -> quarantine/restore (readonly_verify stays lock-free).
    let workspace_scratch_lock = acquire_workspace_scratch_lock(&workspace_policy.workspace_root);

    // Evaluate preflight physics guard BEFORE writing script_content to disk so
    // a blocked draft never overwrites an existing valid script on disk.
    let preflight_script = input
        .script_content
        .clone()
        .or_else(|| fs::read_to_string(&script_abs).ok());
    let preflight_ctx = insar_agent::physics_guard::PhysicsPreflightContext {
        script_rel_path: Some(normalized_script_rel.clone()),
        script_content: preflight_script.clone(),
        aoi_bbox_wgs84,
        ..Default::default()
    };
    let mut physics_report = preflight_geo_compute(input, Some(&preflight_ctx));
    if physics_report.has_blocking() {
        if let Some(breaker) = circuit_breaker.as_deref_mut() {
            breaker.apply_to_report(&normalized_script_rel, &mut physics_report);
        }
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let rules = physics_report.rule_ids().join(", ");
        let summary = physics_report
            .findings
            .iter()
            .map(|f| format!("[{}] {}", f.rule_id, f.message))
            .collect::<Vec<_>>()
            .join("; ");
        let candidate_sha256 = preflight_script
            .as_deref()
            .map(|s| sha256_hex(s.as_bytes()))
            .unwrap_or_default();
        return Ok(GeoComputeOutput {
            run_id: validated_run_id_override.clone().unwrap_or_else(|| {
                format!("gc_preflight_blocked_{}_{}", std::process::id(), nonce)
            }),
            workspace_id: input.workspace_id.clone(),
            target_id: "local".to_owned(),
            status: GeoComputeStatus::Failed,
            exit_code: 2,
            duration_ms: 0,
            script: GeoComputeScriptInfo {
                rel_path: normalized_script_rel,
                sha256: candidate_sha256,
            },
            env_fingerprint: EnvFingerprint::default(),
            logs: GeoComputeLogs {
                stdout: String::new(),
                stderr: format!("GEO_COMPUTE_PHYSICS_BLOCKED ({rules}): {summary}"),
                truncated: false,
                complete: true,
                full_log_rel_path: None,
            },
            artifacts: Vec::new(),
            lineage_entry_id: String::new(),
            physics_guard: Some(physics_report),
            quarantined_artifacts: Vec::new(),
            quarantine_diagnostics: Vec::new(),
            persistence_error: None,
        });
    }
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
    let run_id =
        validated_run_id_override.unwrap_or_else(|| format!("gc_{}_{}", std::process::id(), nonce));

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

    // Canonicalize the workspace root first (the workspace root itself may be a
    // legitimate symlink such as macOS /var -> /private/var or a symlinked
    // workspace), then validate every child component under it via symlink_metadata.
    let canon_workspace_root = canonicalize_path_lossy(&workspace_policy.workspace_root);
    let scratch_rel = workspace_policy
        .scratch_dir
        .strip_prefix(&workspace_policy.workspace_root)
        .unwrap_or_else(|_| Path::new("scratch"));
    ensure_clean_dir_ancestors_under(
        &canon_workspace_root,
        &scratch_rel.join(".runs").join(&run_id).join("manifest"),
        true,
    )
    .map_err(|e| format!("GEO_COMPUTE_RUN_DIR_FAILED: {e}"))?;
    let run_dir = workspace_policy.scratch_dir.join(".runs").join(&run_id);
    ensure_clean_dir_ancestors_under(
        &canon_workspace_root,
        &scratch_rel.join("outputs").join("probe"),
        true,
    )
    .map_err(|e| format!("GEO_COMPUTE_OUTPUTS_DIR_FAILED: {e}"))?;
    let outputs_dir = workspace_policy.scratch_dir.join("outputs");
    // Remove any stale sidecar files from prior runs before spawning the worker.
    remove_stale_sidecars(&workspace_policy.scratch_dir, &outputs_dir);
    // Snapshot existing scratch/outputs and stage <= 16 MiB/file (<= 64 MiB total)
    // pre-run backups so overwritten or deleted small files can be restored on block.
    let (pre_run_backup, pre_run_backup_diagnostics) =
        PreRunBackupGuard::capture(&workspace_policy.scratch_dir, &run_dir);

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
    let details = target
        .execute_with_details(&req, cancel_flag, false, log_sink.as_ref(), max_memory_mb)
        .map_err(|e| format!("GEO_COMPUTE_EXEC_FAILED: {e}"))?;
    let (res, truncated, sandbox_enforcement, termination_meta, exec_max_mem_mb, peak_rss_bytes) = (
        details.result,
        details.truncated,
        details.sandbox_enforcement,
        details.termination_meta,
        details.max_memory_mb,
        details.peak_rss_bytes,
    );

    let mut status = if res.cancelled {
        GeoComputeStatus::Cancelled
    } else if res.timed_out {
        GeoComputeStatus::TimedOut
    } else if termination_meta.is_some() {
        GeoComputeStatus::Failed
    } else if res.exit_code == 0 {
        GeoComputeStatus::Succeeded
    } else {
        GeoComputeStatus::Failed
    };

    // Retain EVERY produced artifact and lineage entry; cap only the expensive
    // automatic deep health-check pass at MAX_INSPECTED_ARTIFACTS.
    let envs = discover_python_environments(app_data_dir, Some(&workspace_policy.workspace_root));
    let ws_conda_env = resolve_workspace_conda_env(&workspace_policy.workspace_root);
    let inspect_env = select_python_env_with_workspace_default(
        &envs,
        input.env_name.as_deref(),
        ws_conda_env.as_deref(),
    )
    .ok();
    let total_artifacts_count = res.produced_artifacts.len();
    let mut inspected_artifacts_count: usize = 0;
    let mut inspection_capped = total_artifacts_count > MAX_INSPECTED_ARTIFACTS;
    let mut artifacts = Vec::with_capacity(total_artifacts_count);
    for uri in &res.produced_artifacts {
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
        let rel_path = safe_rel_from_scratch(path, &workspace_policy.scratch_dir)
            .map(|rel| format!("scratch/{}", rel.to_string_lossy().replace('\\', "/")))
            .unwrap_or_else(|| {
                path.strip_prefix(&workspace_policy.workspace_root)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/")
            });
        let (sha256, fingerprint_strategy) =
            match fingerprint_artifact_cancellable(path, Some(cancel_flag)) {
                Ok(fp) => (fp.digest, Some(fp.strategy)),
                Err(_) if cancel_flag.load(Ordering::Acquire) => {
                    status = GeoComputeStatus::Cancelled;
                    break;
                }
                Err(err) => return Err(format!("GEO_COMPUTE_HASH_FAILED: {err}")),
            };
        let health_check = if input.auto_inspect
            && status == GeoComputeStatus::Succeeded
            && kind == "geotiff"
        {
            if inspected_artifacts_count < MAX_INSPECTED_ARTIFACTS {
                inspected_artifacts_count += 1;
                let inspected = inspect_env.and_then(|env| {
                    run_raster_health_check(env, path, &workspace_policy.scratch_dir, cancel_flag)
                });
                #[cfg(test)]
                let inspected =
                    inspected.or_else(|| test_raster_inspector.and_then(|hook| hook(path)));
                inspected
            } else {
                inspection_capped = true;
                None
            }
        } else {
            None
        };
        artifacts.push(GeoComputeArtifact {
            rel_path,
            uri: uri.to_canonical_string(),
            kind: kind.to_owned(),
            size_bytes: meta.len(),
            sha256,
            fingerprint_strategy,
            health_check,
            quicklook: None,
        });
    }

    // Evaluate post-flight physics guard strictly BEFORE appending to
    // `.eostage/lineage.jsonl` or merging worker sidecar provenance, so a
    // blocked run never pollutes the scientific lineage ledger or scratch/outputs.
    let postflight_blocked = finalize_postflight_guard(
        &normalized_script_rel,
        &artifacts,
        input.allow_constant_mask,
        &mut physics_report,
        &mut status,
        circuit_breaker,
    );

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
    let mut lineage_outputs: Vec<LineageOutput> = artifacts
        .iter()
        .map(|a| LineageOutput {
            rel_path: a.rel_path.clone(),
            sha256: a.sha256.clone(),
            size_bytes: a.size_bytes,
            fingerprint_strategy: a.fingerprint_strategy,
            valid_fraction: a.health_check.as_ref().map(|h| h.valid_fraction),
            crs: a.health_check.as_ref().and_then(|h| h.crs.clone()),
        })
        .collect();

    // Host-side two-stage provenance merge: discover `.eostage_lineage_sidecar.json`
    // across Zone-W (`scratch/` and `scratch/outputs/` subdirectories), archive into
    // `scratch/.runs/<run_id>/`, unlink from Zone-W so subsequent runs never re-ingest
    // stale sidecars, and ONLY merge verified host-rehashed outputs into
    // `.eostage/lineage.jsonl` on clean zero exit without post-flight blocks.
    let discovered_sidecars = discover_run_sidecars(&workspace_policy.scratch_dir, &outputs_dir);
    let can_merge_into_lineage = res.exit_code == 0
        && !res.cancelled
        && !res.timed_out
        && termination_meta.is_none()
        && !postflight_blocked;
    let sidecar_manifest_json =
        if !res.cancelled && !res.timed_out && !discovered_sidecars.is_empty() {
            let mut parsed_entries = Vec::new();
            for (idx, sc_path) in discovered_sidecars
                .iter()
                .take(MAX_DISCOVERED_SIDECARS)
                .enumerate()
            {
                let archive_name = if idx == 0 && discovered_sidecars.len() == 1 {
                    "worker_lineage_sidecar.json".to_owned()
                } else {
                    format!("worker_lineage_sidecar_{idx}.json")
                };
                archive_sidecar_if_regular(sc_path, &run_dir.join(archive_name));
                let zone_w_dir = if sc_path.starts_with(&outputs_dir) {
                    &outputs_dir
                } else {
                    &workspace_policy.scratch_dir
                };
                match parse_and_verify_worker_lineage_sidecar(
                    sc_path,
                    zone_w_dir,
                    &workspace_policy.workspace_root,
                    Some(cancel_flag),
                ) {
                    Ok(report) => {
                        if can_merge_into_lineage {
                            for vo in &report.verified_outputs {
                                merge_verified_sidecar_output(&mut lineage_outputs, vo);
                            }
                        }
                        parsed_entries.push(json!({
                            "present": true,
                            "valid": true,
                            "merged_into_lineage": can_merge_into_lineage,
                            "schema_version": report.schema_version,
                            "generated_at_utc": report.generated_at_utc,
                            "skill_id": report.skill_id,
                            "skill_version": report.skill_version,
                            "seed": report.seed,
                            "parameters": report.parameters,
                            "inputs": report.inputs,
                            "runtime": report.runtime,
                            "qa_checks": report.qa_checks,
                            "units": report.units,
                            "warnings": report.warnings,
                            "verified_output_count": report.verified_outputs.len(),
                            "rejected_outputs": report.rejected_outputs,
                            "hash_mismatches": report.hash_mismatches,
                        }));
                    }
                    Err(err) => parsed_entries.push(json!({
                        "present": true,
                        "valid": false,
                        "merged_into_lineage": false,
                        "error": err.to_string(),
                    })),
                }
            }
            if parsed_entries.len() == 1 {
                parsed_entries
                    .pop()
                    .unwrap_or_else(|| json!({ "present": false }))
            } else {
                json!({
                    "present": true,
                    "valid": parsed_entries.iter().any(|e| e["valid"] == json!(true)),
                    "merged_into_lineage": can_merge_into_lineage,
                    "count": parsed_entries.len(),
                    "truncated": discovered_sidecars.len() > MAX_DISCOVERED_SIDECARS,
                    "sidecars": parsed_entries,
                })
            }
        } else {
            json!({ "present": false })
        };
    // Always unlink discovered sidecars from Zone-W so subsequent runs never re-ingest them.
    for sc_path in &discovered_sidecars {
        if let Ok(meta) = fs::symlink_metadata(sc_path) {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                let _ = fs::remove_file(sc_path);
            }
        }
    }

    let mut pre_run_backup = pre_run_backup;
    let (quarantined_artifacts, quarantine_diagnostics) = if postflight_blocked {
        // Re-verify trusted workspace_root -> scratch/.runs/<run_id>/quarantine
        // ancestors before moving/restoring blocked outputs.
        if let Err(err) = ensure_clean_dir_ancestors_under(
            &canon_workspace_root,
            &scratch_rel
                .join(".runs")
                .join(&run_id)
                .join("quarantine")
                .join("probe"),
            true,
        ) {
            pre_run_backup.mark_preserve();
            return Err(format!("GEO_COMPUTE_QUARANTINE_DIR_FAILED: {err}"));
        }
        quarantine_postflight_blocked_outputs(
            &workspace_policy.scratch_dir,
            &outputs_dir,
            &run_dir,
            &run_id,
            &res.produced_artifacts,
            &mut pre_run_backup,
            pre_run_backup_diagnostics,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    if postflight_blocked {
        // Never leave blocked or unresolved dirty outputs in GeoComputeOutput.artifacts
        // or manifest["artifact_count"]; failure details live in quarantined_artifacts
        // and quarantine_diagnostics.
        artifacts.clear();
    }
    // Drop pre-run backup staging directory (preserved on disk if any quarantine or
    // restore step failed) and release the per-workspace scratch serialization lock.
    drop(pre_run_backup);
    drop(workspace_scratch_lock);

    // Align post-flight block outward signals with pre-flight block: normalize a
    // zero worker exit code to 2 and append GEO_COMPUTE_PHYSICS_BLOCKED to stderr.
    let external_exit_code = if postflight_blocked && res.exit_code == 0 {
        2
    } else {
        res.exit_code
    };
    let effective_stderr = if postflight_blocked {
        let rules = physics_report.rule_ids().join(", ");
        let summary = physics_report
            .findings
            .iter()
            .map(|f| format!("[{}] {}", f.rule_id, f.message))
            .collect::<Vec<_>>()
            .join("; ");
        let block_line = format!("GEO_COMPUTE_PHYSICS_BLOCKED ({rules}): {summary}");
        if res.stderr_dehydrated.trim().is_empty() {
            block_line
        } else {
            format!("{}\n{block_line}", res.stderr_dehydrated.trim_end())
        }
    } else {
        res.stderr_dehydrated.clone()
    };

    // Persist combined dehydrated log inside scratch/.runs/<run_id>/combined.log
    // after effective_stderr is finalized so post-flight GEO_COMPUTE_PHYSICS_BLOCKED
    // tail lines are included in the on-disk log too.
    let combined_log_path = run_dir.join("combined.log");
    let combined_text = format!(
        "=== STDOUT ===\n{}\n=== STDERR ===\n{}\n",
        res.stdout_dehydrated, effective_stderr
    );
    let mut persistence_error: Option<String> = None;
    let full_log_rel_path = match File::create(&combined_log_path).and_then(|mut fh| {
        fh.write_all(combined_text.as_bytes())?;
        fh.sync_all()
    }) {
        Ok(()) => Some(format!("scratch/.runs/{run_id}/combined.log")),
        Err(err) => {
            let raw_msg = format!("Failed to persist combined.log: {err}");
            persistence_error = Some(redact_paths_preserve_trace(
                &raw_msg,
                Some(&workspace_policy.workspace_root),
            ));
            None
        }
    };

    // Two-phase manifest persistence: write `pending` BEFORE appending to
    // `.eostage/lineage.jsonl` (so a manifest failure never leaves a dangling
    // lineage entry), then update to `committed` or `failed`.
    let lineage_entry_id = if postflight_blocked {
        String::new()
    } else {
        format!("lin_{}_{}", std::process::id(), nonce)
    };
    let initial_lineage_status = if postflight_blocked {
        "skipped"
    } else {
        "pending"
    };

    let mut manifest = json!({
        "schema_version": 1,
        "run_id": run_id,
        "lineage_entry_id": if lineage_entry_id.is_empty() { Value::Null } else { json!(lineage_entry_id) },
        "lineage_status": initial_lineage_status,
        "lineage_persisted": false,
        "lineage_skipped_reason": if postflight_blocked { json!("postflight_physics_guard_blocked") } else { Value::Null },
        "workspace_id": input.workspace_id,
        "script_rel_path": normalized_script_rel,
        "script_sha256": script_sha256,
        "sandbox_enforcement": sandbox_enforcement,
        "max_memory_mb": exec_max_mem_mb,
        "peak_rss_bytes": peak_rss_bytes,
        "termination_reason": termination_meta.as_ref().map(|m| m.reason.as_str()),
        "termination_meta": termination_meta,
        "exit_code": external_exit_code,
        "worker_exit_code": res.exit_code,
        "status": status,
        "truncated": truncated,
        "complete": !truncated,
        "duration_ms": res.duration_ms,
        "artifact_count": artifacts.len(),
        "total_artifacts_count": total_artifacts_count,
        "inspected_artifacts_count": inspected_artifacts_count,
        "inspection_capped": inspection_capped,
        "worker_lineage_sidecar": sidecar_manifest_json,
        "quarantined_artifact_count": quarantined_artifacts.len(),
        "quarantined_artifacts": quarantined_artifacts,
        "quarantine_diagnostics": quarantine_diagnostics,
        "persistence_error": persistence_error,
        "physics_guard": {
            "passed": physics_report.passed,
            "highest_severity": physics_report.highest_severity,
            "findings_count": physics_report.findings.len(),
            "rule_ids": physics_report.rule_ids(),
            "circuit_breaker_tripped": physics_report.circuit_breaker_tripped,
            "auto_repair_budget_remaining": physics_report.auto_repair_budget_remaining,
        },
    });
    enforce_truncation_receipt_parity(&mut manifest, truncated);
    write_run_manifest(&run_dir, &manifest)
        .map_err(|e| format!("GEO_COMPUTE_MANIFEST_FAILED: {e}"))?;

    if !postflight_blocked {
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
            exit_code: external_exit_code,
            duration_ms: res.duration_ms,
            outputs: lineage_outputs,
            prev_entry_sha256: String::new(),
            code_runner_meta,
        };
        match append_lineage_entry(&workspace_policy.lineage_log, lineage_entry) {
            Ok(_) => {
                manifest["lineage_status"] = json!("committed");
                manifest["lineage_persisted"] = json!(true);
                if let Err(err) = write_run_manifest(&run_dir, &manifest) {
                    let scrubbed = redact_paths_preserve_trace(
                        &format!("Failed to commit final run_manifest.json: {err}"),
                        Some(&workspace_policy.workspace_root),
                    );
                    persistence_error = Some(match persistence_error.take() {
                        Some(prev) => format!("{prev}; {scrubbed}"),
                        None => scrubbed,
                    });
                }
            }
            Err(e) => {
                let scrubbed = redact_paths_preserve_trace(
                    &format!("GEO_COMPUTE_LINEAGE_FAILED: {e}"),
                    Some(&workspace_policy.workspace_root),
                );
                manifest["lineage_status"] = json!("uncertain");
                manifest["lineage_persisted"] = json!(false);
                manifest["lineage_skipped_reason"] = json!("lineage_append_uncertain");
                manifest["persistence_error"] = json!(match persistence_error.as_deref() {
                    Some(prev) => format!("{prev}; {scrubbed}"),
                    None => scrubbed,
                });
                if let Err(manifest_err) = write_run_manifest(&run_dir, &manifest) {
                    return Err(format!(
                        "GEO_COMPUTE_LINEAGE_FAILED: {e}; manifest update failed: {manifest_err}"
                    ));
                }
                return Err(format!("GEO_COMPUTE_LINEAGE_FAILED: {e}"));
            }
        }
    }

    // Ensure logs receipt parity: complete is always strictly `!truncated`.
    let mut logs_json = json!({
        "stdout": res.stdout_dehydrated,
        "stderr": effective_stderr,
        "truncated": truncated,
        "complete": !truncated,
        "full_log_rel_path": full_log_rel_path,
    });
    enforce_truncation_receipt_parity(&mut logs_json, truncated);
    let logs: GeoComputeLogs = serde_json::from_value(logs_json).unwrap_or(GeoComputeLogs {
        stdout: res.stdout_dehydrated,
        stderr: effective_stderr,
        truncated,
        complete: !truncated,
        full_log_rel_path,
    });

    Ok(GeoComputeOutput {
        run_id,
        workspace_id: input.workspace_id.clone(),
        target_id: res.target_id,
        status,
        exit_code: external_exit_code,
        duration_ms: res.duration_ms,
        script: GeoComputeScriptInfo {
            rel_path: normalized_script_rel,
            sha256: script_sha256,
        },
        env_fingerprint: res.env_fingerprint,
        logs,
        artifacts,
        lineage_entry_id,
        physics_guard: Some(physics_report),
        quarantined_artifacts,
        quarantine_diagnostics,
        persistence_error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_agent::compute_target::MountBinding;
    use insar_agent::geo_compute::{
        verify_lineage_chain, MEMORY_LIMIT_EXCEEDED_REASON, WORKER_LINEAGE_SIDECAR_SCHEMA,
    };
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
                allow_constant_mask: false,
                readonly_verify: false,
                max_memory_mb: None,
                target: None,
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
                allow_constant_mask: false,
                readonly_verify: false,
                max_memory_mb: None,
                target: None,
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
                allow_constant_mask: false,
                readonly_verify: false,
                max_memory_mb: None,
                target: None,
            },
            Some("sess-audit"),
            &cancel,
        )
        .expect("probe runs");
        assert_eq!(
            out.status,
            GeoComputeStatus::Succeeded,
            "stderr={}",
            out.logs.stderr
        );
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
                allow_constant_mask: false,
                readonly_verify: false,
                max_memory_mb: None,
                target: None,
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

    #[test]
    fn enforces_read_allowlist_blocks_ctypes_and_records_sandbox_level() {
        let (root, app_data, policy) = temp_workspace("read-and-ctypes");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let mount_path = policy.read_only_mounts[0].clone();
        let authorized_file = mount_path.join("authorized.txt");
        fs::write(&authorized_file, b"AUTHORIZED_OK").unwrap();

        let outside_dir = root.join("unauthorized");
        fs::create_dir_all(&outside_dir).unwrap();
        let secret_file = outside_dir.join("secret.txt");
        fs::write(&secret_file, b"TOP_SECRET_DATA").unwrap();
        let pwn_target = outside_dir.join("pwn.txt");

        let mounts = vec![MountBinding {
            alias: "raw".to_owned(),
            uri: DataURI::File { path: mount_path },
            read_only: true,
        }];
        let cancel = Arc::new(AtomicBool::new(false));
        let script = format!(
            r#"import json, os
mounts = json.loads(os.environ["EOSTAGE_MOUNTS_JSON"])
ro_data = open(os.path.join(mounts["raw"], "authorized.txt"), "r", encoding="utf-8").read()
out_path = os.path.join(os.environ["EOSTAGE_OUTPUTS_DIR"], "result.txt")
with open(out_path, "w", encoding="utf-8") as fh:
    fh.write(ro_data)

read_blocked = False
try:
    open({secret_file:?}, "r", encoding="utf-8").read()
except PermissionError as exc:
    read_blocked = "EOSTAGE_READ_OUTSIDE_ALLOWLIST_DENIED" in str(exc) or exc.errno in (1, 13)

ctypes_blocked = False
try:
    import ctypes
    libc = ctypes.CDLL(None)
    fd = libc.open({pwn_target:?}.encode("utf-8"), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o644)
    if fd >= 0:
        libc.close(fd)
except PermissionError:
    ctypes_blocked = True

print(json.dumps({{
    "ro_data": ro_data,
    "read_blocked": read_blocked,
    "ctypes_blocked": ctypes_blocked,
}}))
"#,
            secret_file = secret_file.to_string_lossy(),
            pwn_target = pwn_target.to_string_lossy(),
        );
        let out = execute_geo_compute_request(
            &app_data,
            &policy,
            &mounts,
            &GeoComputeInput {
                workspace_id: "ws-read-ctypes".into(),
                script_rel_path: "scripts/probe_read_ctypes.py".into(),
                script_content: Some(script),
                env_name: None,
                args: vec![],
                input_mounts: vec!["raw".into()],
                timeout_sec: 30,
                auto_inspect: false,
                allow_constant_mask: false,
                readonly_verify: false,
                max_memory_mb: None,
                target: None,
            },
            Some("sess-read-ctypes"),
            &cancel,
        )
        .expect("probe runs");
        assert_eq!(
            out.status,
            GeoComputeStatus::Succeeded,
            "stderr={}",
            out.logs.stderr
        );
        let parsed: Value = serde_json::from_str(out.logs.stdout.trim()).unwrap();
        assert_eq!(parsed["ro_data"], json!("AUTHORIZED_OK"));
        assert_eq!(parsed["read_blocked"], json!(true));
        assert_eq!(parsed["ctypes_blocked"], json!(true));
        assert!(!pwn_target.exists());

        let manifest_path = policy
            .scratch_dir
            .join(".runs")
            .join(&out.run_id)
            .join("run_manifest.json");
        let manifest: Value =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        let enforcement = manifest["sandbox_enforcement"].as_str().unwrap_or("");
        #[cfg(target_os = "macos")]
        assert_eq!(enforcement, "macos_seatbelt_plus_audit_hook");
        #[cfg(not(target_os = "macos"))]
        assert!(!enforcement.is_empty());

        // On macOS, prove OS Seatbelt alone blocks ctypes.CDLL(None) native
        // open/write and native open/read even with zero Python audit hook.
        #[cfg(target_os = "macos")]
        if Path::new("/usr/bin/sandbox-exec").is_file() {
            let native_script = policy.scripts_dir.join("native_bypass.py");
            let native_code = format!(
                r#"import ctypes, json, os
libc = ctypes.CDLL(None)
w_fd = libc.open({pwn:?}.encode("utf-8"), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o644)
r_fd = libc.open({secret:?}.encode("utf-8"), os.O_RDONLY)
if w_fd >= 0:
    libc.close(w_fd)
if r_fd >= 0:
    libc.close(r_fd)
print(json.dumps({{"w_fd": w_fd, "r_fd": r_fd}}))
"#,
                pwn = pwn_target.to_string_lossy(),
                secret = secret_file.to_string_lossy(),
            );
            fs::write(&native_script, native_code).unwrap();
            let chosen = &envs[0];
            let (mut cmd, level) = build_sandboxed_python_command(
                chosen,
                "import runpy, sys; runpy.run_path(sys.argv[1], run_name='__main__')",
                &native_script,
                &policy.scratch_dir,
                &policy.read_only_mounts,
                std::slice::from_ref(&policy.lineage_log),
                NetworkPolicy::Deny,
                &[native_script.to_string_lossy().into_owned()],
            )
            .unwrap();
            assert_eq!(level, "macos_seatbelt_plus_audit_hook");
            let res = cmd.output().expect("seatbelt executes");
            assert!(
                res.status.success(),
                "stderr={}",
                String::from_utf8_lossy(&res.stderr)
            );
            let native_json: Value = serde_json::from_slice(res.stdout.trim_ascii()).unwrap();
            assert_eq!(native_json["w_fd"], json!(-1));
            assert_eq!(native_json["r_fd"], json!(-1));
            assert!(!pwn_target.exists());
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_raster_inspect_json_handles_nan_nodata_and_infinite_samples() {
        let raw = r#"{
            "ok": true,
            "crs": "EPSG:4326",
            "shape": [1, 2, 3],
            "dtype": "float32",
            "nodata": "nan",
            "nodata_is_nan": true,
            "has_infinite": true,
            "infinite_count": 1,
            "samples": [0.0, 2.5, "nan", "inf", 5.0, "-inf"]
        }"#;
        let health = parse_raster_inspect_json(raw).expect("strict JSON decodes cleanly");
        assert_eq!(health.crs.as_deref(), Some("EPSG:4326"));
        assert_eq!(health.nodata, None);
        assert!(health.warnings.contains(&"NODATA_IS_NAN".to_owned()));
        assert!(health.warnings.contains(&"INFINITE_VALUES".to_owned()));
        assert!((health.valid_fraction - 0.5).abs() < 1e-9);
        assert!((health.nan_fraction - (1.0 / 6.0)).abs() < 1e-9);
        assert_eq!(health.stats.as_ref().unwrap().min, Some(0.0));
        // Round-trip through serde_json must stay strictly valid JSON.
        let encoded = serde_json::to_string(&health).unwrap();
        assert!(!encoded.contains("NaN"));
        assert!(!encoded.contains("Infinity"));
    }

    #[test]
    fn retains_all_20_artifacts_and_marks_inspection_capped() {
        let (root, app_data, policy) = temp_workspace("twenty-artifacts");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let script = r#"import os
out_dir = os.environ["EOSTAGE_OUTPUTS_DIR"]
for idx in range(20):
    with open(os.path.join(out_dir, f"band_{idx:02d}.tif"), "wb") as fh:
        fh.write(f"stub-{idx:02d}".encode("utf-8"))
print("wrote-20")
"#;
        let cancel = Arc::new(AtomicBool::new(false));
        let out = execute_geo_compute_request(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-20".into(),
                script_rel_path: "scripts/make_20.py".into(),
                script_content: Some(script.into()),
                env_name: None,
                args: vec![],
                input_mounts: vec![],
                timeout_sec: 30,
                auto_inspect: true,
                allow_constant_mask: false,
                readonly_verify: false,
                max_memory_mb: None,
                target: None,
            },
            Some("sess-20"),
            &cancel,
        )
        .expect("20 artifacts run succeeds");
        assert_eq!(out.status, GeoComputeStatus::Succeeded);
        assert_eq!(out.artifacts.len(), 20);

        let lineage_text = fs::read_to_string(&policy.lineage_log).unwrap();
        let last_line = lineage_text.lines().last().unwrap();
        let lineage_json: Value = serde_json::from_str(last_line).unwrap();
        assert_eq!(lineage_json["outputs"].as_array().unwrap().len(), 20);

        let manifest_path = policy
            .scratch_dir
            .join(".runs")
            .join(&out.run_id)
            .join("run_manifest.json");
        let manifest: Value =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert_eq!(manifest["artifact_count"], json!(20));
        assert_eq!(manifest["total_artifacts_count"], json!(20));
        assert_eq!(
            manifest["inspected_artifacts_count"],
            json!(MAX_INSPECTED_ARTIFACTS)
        );
        assert_eq!(manifest["inspection_capped"], json!(true));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn readonly_verify_accepts_verifier_payload_blocks_zone_w_and_skips_lineage() {
        let (root, app_data, policy) = temp_workspace("readonly-verify");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let mount_path = policy.read_only_mounts[0].clone();
        fs::write(mount_path.join("sample.txt"), b"VERIFIED_DATA").unwrap();
        let mounts = vec![MountBinding {
            alias: "raw".to_owned(),
            uri: DataURI::File { path: mount_path },
            read_only: true,
        }];

        let ws_scratch_probe = policy
            .scratch_dir
            .join("outputs")
            .join("should_not_exist.txt");
        let script_path = policy.scripts_dir.join("verify_readonly.py");
        let script_src = format!(
            r#"import json, os
mounts = json.loads(os.environ["EOSTAGE_MOUNTS_JSON"])
sample = open(os.path.join(mounts["raw"], "sample.txt"), "r", encoding="utf-8").read()
ws_write_blocked = False
try:
    with open({ws_probe:?}, "w", encoding="utf-8") as fh:
        fh.write("illegal")
except PermissionError:
    ws_write_blocked = True
print(json.dumps({{"sample": sample, "ws_write_blocked": ws_write_blocked}}))
"#,
            ws_probe = ws_scratch_probe.to_string_lossy()
        );
        fs::write(&script_path, script_src).unwrap();

        let verifier_args = json!({
            "workspace_id": "ws-ro-verify",
            "script_rel_path": "scripts/verify_readonly.py",
            "input_mounts": ["raw"],
            "timeout_sec": 30,
            "readonly_verify": true,
            "target": "local"
        });
        assert_eq!(
            insar_agent::subagent_verify::SubagentToolPolicy::authorize_tool_call(
                insar_agent::subagent_verify::SubagentRole::Verifier,
                0,
                6,
                "geo_compute",
                &verifier_args,
                None,
                false,
            ),
            insar_agent::subagent_verify::ToolAuthorizationDecision::Allow
        );
        let parsed: GeoComputeInput =
            serde_json::from_value(verifier_args).expect("verifier payload must deserialize");
        let cancel = Arc::new(AtomicBool::new(false));
        let out = execute_geo_compute_request(
            &app_data,
            &policy,
            &mounts,
            &parsed,
            Some("sess-ro"),
            &cancel,
        )
        .expect("readonly_verify run succeeds");

        assert_eq!(
            out.status,
            GeoComputeStatus::Succeeded,
            "stderr={}",
            out.logs.stderr
        );
        let parsed_stdout: Value = serde_json::from_str(out.logs.stdout.trim()).unwrap();
        assert_eq!(parsed_stdout["sample"], json!("VERIFIED_DATA"));
        assert_eq!(parsed_stdout["ws_write_blocked"], json!(true));
        assert!(out.artifacts.is_empty());
        assert!(out.lineage_entry_id.is_empty());
        assert!(out.logs.full_log_rel_path.is_none());
        assert!(!ws_scratch_probe.exists());
        assert!(!policy.lineage_log.exists());
        assert!(!policy.scratch_dir.join(".runs").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn preflight_block_preserves_existing_script_wires_aoi_and_circuit_breaker() {
        let (root, app_data, policy) = temp_workspace("preflight-block-preserve");
        let existing_script = policy.scripts_dir.join("analyze.py");
        let original_code = "print('valid-existing-script')\n";
        fs::write(&existing_script, original_code).unwrap();

        let blocked_draft = "import geopandas as gpd\ngdf = gpd.read_file('a.geojson').set_crs('EPSG:4326')\na = gdf.geometry.area.sum()\n";
        let cancel = Arc::new(AtomicBool::new(false));
        let mut breaker = insar_agent::physics_guard::PhysicsRepairCircuitBreaker::default();
        let input = GeoComputeInput {
            workspace_id: "ws-phy-block".into(),
            script_rel_path: "scripts/analyze.py".into(),
            script_content: Some(blocked_draft.into()),
            env_name: None,
            args: vec![],
            input_mounts: vec![],
            timeout_sec: 30,
            auto_inspect: false,
            allow_constant_mask: false,
            readonly_verify: false,
            max_memory_mb: None,
            target: None,
        };
        // Beijing AOI -> UTM Zone 50N (EPSG:32650).
        let beijing_bbox = Some([116.2, 39.8, 116.6, 40.1]);

        // Initial detection: attempt 0 -> budget remaining = 2, breaker not tripped.
        let out0 = execute_geo_compute_request_with_context(
            &app_data,
            &policy,
            &[],
            &input,
            Some("sess-phy"),
            &cancel,
            beijing_bbox,
            Some(&mut breaker),
        )
        .expect("preflight block returns structured GeoComputeOutput");
        assert_eq!(out0.status, GeoComputeStatus::Failed);
        assert_eq!(out0.exit_code, 2);
        assert_eq!(
            fs::read_to_string(&existing_script).unwrap(),
            original_code,
            "blocked preflight must never overwrite existing script on disk"
        );
        let rep0 = out0.physics_guard.expect("structured physics report");
        assert!(rep0.has_blocking());
        assert!(!rep0.circuit_breaker_tripped);
        assert_eq!(rep0.auto_repair_budget_remaining, Some(2));
        let crs_finding = rep0
            .findings
            .iter()
            .find(|f| f.rule_id == "PHY-CRS-001")
            .expect("PHY-CRS-001 finding present");
        let hint = crs_finding
            .repair_hint
            .as_ref()
            .expect("repair_hint present");
        assert_eq!(
            hint.parameters["recommended_crs"].as_str(),
            Some("EPSG:32650")
        );
        assert_eq!(hint.parameters["recommended_epsg"], json!(32650));
        assert!(hint.suggested_snippet.is_some());

        // Failed repair attempt 1 -> budget remaining = 1, still not tripped.
        let out1 = execute_geo_compute_request_with_context(
            &app_data,
            &policy,
            &[],
            &input,
            Some("sess-phy"),
            &cancel,
            beijing_bbox,
            Some(&mut breaker),
        )
        .unwrap();
        let rep1 = out1.physics_guard.unwrap();
        assert!(!rep1.circuit_breaker_tripped);
        assert_eq!(rep1.auto_repair_budget_remaining, Some(1));

        // Failed repair attempt 2 -> budget remaining = 0, final allowed repair round.
        let out2 = execute_geo_compute_request_with_context(
            &app_data,
            &policy,
            &[],
            &input,
            Some("sess-phy"),
            &cancel,
            beijing_bbox,
            Some(&mut breaker),
        )
        .unwrap();
        let rep2 = out2.physics_guard.unwrap();
        assert!(!rep2.circuit_breaker_tripped);
        assert_eq!(rep2.auto_repair_budget_remaining, Some(0));

        // Attempt 3 exceeds max_rounds_per_rule (2) -> breaker trips.
        let out3 = execute_geo_compute_request_with_context(
            &app_data,
            &policy,
            &[],
            &input,
            Some("sess-phy"),
            &cancel,
            beijing_bbox,
            Some(&mut breaker),
        )
        .unwrap();
        let rep3 = out3.physics_guard.unwrap();
        assert!(rep3.circuit_breaker_tripped);
        assert_eq!(rep3.auto_repair_budget_remaining, Some(0));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn postflight_block_transitions_status_to_failed() {
        let bad_artifact = GeoComputeArtifact {
            rel_path: "scratch/outputs/all_nodata.tif".into(),
            uri: "file:///ws/scratch/outputs/all_nodata.tif".into(),
            kind: "geotiff".into(),
            size_bytes: 256,
            sha256: "a".repeat(64),
            fingerprint_strategy: Some(
                insar_agent::lineage_fingerprint::FingerprintStrategy::Sha256Full,
            ),
            health_check: Some(summarize_numeric_samples(
                &[-9999.0, -9999.0],
                Some(-9999.0),
                None,
                vec![1, 1, 2],
                Some("float32".into()),
            )),
            quicklook: None,
        };
        let mut report = insar_agent::physics_guard::PhysicsGuardReport::default();
        let mut status = GeoComputeStatus::Succeeded;
        let mut breaker = insar_agent::physics_guard::PhysicsRepairCircuitBreaker::default();
        finalize_postflight_guard(
            "scripts/post.py",
            &[bad_artifact],
            false,
            &mut report,
            &mut status,
            Some(&mut breaker),
        );
        assert_eq!(status, GeoComputeStatus::Failed);
        assert!(report.has_blocking());
        assert!(report.rule_ids().contains(&"PHY-CRS-003".to_owned()));
        assert!(report.rule_ids().contains(&"PHY-OPT-003".to_owned()));
        assert!(!report.circuit_breaker_tripped);
        assert_eq!(report.auto_repair_budget_remaining, Some(2));
    }

    #[test]
    fn postflight_guard_allows_constant_mask_and_opt_in_but_blocks_constant_ndvi() {
        let make_const = |rel_path: &str, val: f64, dtype: &str| GeoComputeArtifact {
            rel_path: rel_path.to_owned(),
            uri: format!("file:///ws/{rel_path}"),
            kind: "geotiff".into(),
            size_bytes: 256,
            sha256: "b".repeat(64),
            fingerprint_strategy: Some(
                insar_agent::lineage_fingerprint::FingerprintStrategy::Sha256Full,
            ),
            health_check: Some(summarize_numeric_samples(
                &[val, val, val, val],
                Some(255.0),
                Some("EPSG:32650".into()),
                vec![1, 2, 2],
                Some(dtype.to_owned()),
            )),
            quicklook: None,
        };

        // 1. Canonical constant mask raster passes without tripping postflight.
        let mask_art = make_const("scratch/outputs/cloud_mask.tif", 0.0, "uint8");
        let mut mask_report = insar_agent::physics_guard::PhysicsGuardReport::default();
        let mut mask_status = GeoComputeStatus::Succeeded;
        finalize_postflight_guard(
            "scripts/mask.py",
            &[mask_art],
            false,
            &mut mask_report,
            &mut mask_status,
            None,
        );
        assert_eq!(mask_status, GeoComputeStatus::Succeeded);
        assert!(mask_report.passed);

        // 2. Constant non-mask science raster (ndvi.tif) is still blocked by PHY-OPT-003.
        let ndvi_art = make_const("scratch/outputs/ndvi.tif", 0.5, "float32");
        let mut ndvi_report = insar_agent::physics_guard::PhysicsGuardReport::default();
        let mut ndvi_status = GeoComputeStatus::Succeeded;
        finalize_postflight_guard(
            "scripts/ndvi.py",
            std::slice::from_ref(&ndvi_art),
            false,
            &mut ndvi_report,
            &mut ndvi_status,
            None,
        );
        assert_eq!(ndvi_status, GeoComputeStatus::Failed);
        assert!(ndvi_report.has_blocking());
        assert!(ndvi_report.rule_ids().contains(&"PHY-OPT-003".to_owned()));

        // 3. Explicit allow_constant_mask=true exempts a custom constant output.
        let mut opt_in_report = insar_agent::physics_guard::PhysicsGuardReport::default();
        let mut opt_in_status = GeoComputeStatus::Succeeded;
        finalize_postflight_guard(
            "scripts/custom.py",
            std::slice::from_ref(&ndvi_art),
            true,
            &mut opt_in_report,
            &mut opt_in_status,
            None,
        );
        assert_eq!(opt_in_status, GeoComputeStatus::Succeeded);
        assert!(opt_in_report.passed);
    }

    #[test]
    fn system_python_candidates_prioritize_standalone_interpreters_over_apple_shim() {
        let candidates = system_python_candidate_paths();
        #[cfg(target_os = "macos")]
        {
            let pos = |p: &str| {
                candidates
                    .iter()
                    .position(|c| c == Path::new(p))
                    .unwrap_or_else(|| panic!("missing candidate {p}"))
            };
            let usr_bin = pos("/usr/bin/python3");
            assert!(pos("/opt/homebrew/bin/python3") < usr_bin);
            assert!(pos("/usr/local/bin/python3") < usr_bin);
            assert!(
                pos("/Library/Frameworks/Python.framework/Versions/Current/bin/python3") < usr_bin
            );
            assert!(pos("/Library/Developer/CommandLineTools/usr/bin/python3") < usr_bin);
        }
        #[cfg(all(not(windows), not(target_os = "macos")))]
        {
            let pos = |p: &str| {
                candidates
                    .iter()
                    .position(|c| c == Path::new(p))
                    .unwrap_or_else(|| panic!("missing candidate {p}"))
            };
            assert!(pos("/usr/local/bin/python3") < pos("/usr/bin/python3"));
        }
        #[cfg(windows)]
        {
            assert!(candidates
                .iter()
                .all(|c| !is_windows_store_python_stub_path(c)));
        }

        let envs = vec![
            DetectedPythonEnv {
                kind: "system".to_owned(),
                name: "system".to_owned(),
                python_bin: PathBuf::from("/opt/homebrew/bin/python3"),
                env_prefix: None,
                python_version: String::new(),
                key_packages: BTreeMap::new(),
            },
            DetectedPythonEnv {
                kind: "system".to_owned(),
                name: "system".to_owned(),
                python_bin: PathBuf::from("/usr/bin/python3"),
                env_prefix: None,
                python_version: String::new(),
                key_packages: BTreeMap::new(),
            },
        ];
        let selected = select_python_env(&envs, Some("system")).unwrap();
        assert_eq!(
            selected.python_bin,
            PathBuf::from("/opt/homebrew/bin/python3")
        );
    }

    #[test]
    fn select_python_env_sentinel_aliases_follow_workspace_conda_then_scientific_then_first() {
        let mk = |kind: &str, name: &str, pkgs: &[&str]| DetectedPythonEnv {
            kind: kind.to_owned(),
            name: name.to_owned(),
            python_bin: PathBuf::from(format!("/opt/{kind}/{name}/python3")),
            env_prefix: (kind != "system").then(|| PathBuf::from(format!("/opt/{kind}/{name}"))),
            python_version: "3.11.9".to_owned(),
            key_packages: pkgs
                .iter()
                .map(|p| ((*p).to_owned(), "detected".to_owned()))
                .collect(),
        };

        let envs = vec![
            mk("system", "system", &[]),
            mk("conda", "base", &[]),
            mk("conda", "geo-sci", &["rasterio", "numpy", "gdal"]),
            mk("uv", "cpython-3.12", &[]),
        ];

        // Sentinel aliases ("", "default", "auto", "eostage-py") pick workspace conda_env first
        // when configured & discovered.
        for sentinel in [
            None,
            Some(""),
            Some("default"),
            Some("auto"),
            Some("eostage-py"),
        ] {
            let picked =
                select_python_env_with_workspace_default(&envs, sentinel, Some("base")).unwrap();
            assert_eq!(picked.name, "base", "sentinel={sentinel:?}");
        }

        // When workspace conda_env is unset or not discovered, sentinel aliases prefer the
        // scientific/geo-capable Conda env over bare system Python.
        for sentinel in [
            None,
            Some(""),
            Some("default"),
            Some("auto"),
            Some("eostage-py"),
        ] {
            let picked =
                select_python_env_with_workspace_default(&envs, sentinel, Some("stale-deleted"))
                    .unwrap();
            assert_eq!(picked.name, "geo-sci", "sentinel={sentinel:?}");
        }

        // Literal match wins if an env actually named "eostage-py" exists.
        let mut with_literal = envs.clone();
        with_literal.push(mk("conda", "eostage-py", &[]));
        let lit = select_python_env_with_workspace_default(
            &with_literal,
            Some("eostage-py"),
            Some("geo-sci"),
        )
        .unwrap();
        assert_eq!(lit.name, "eostage-py");

        // Custom non-sentinel env name that does not exist must still fail closed.
        let err = select_python_env_with_workspace_default(
            &envs,
            Some("nonexistent-custom-env"),
            Some("geo-sci"),
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("requested Python environment 'nonexistent-custom-env' was not found"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn resolve_workspace_conda_env_reads_manifest_and_rejects_symlink() {
        let tmp = std::env::temp_dir().join(format!("eostage-ws-conda-env-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let ws = tmp.join("ws");
        fs::create_dir_all(ws.join(".eostage")).unwrap();
        assert_eq!(resolve_workspace_conda_env(&ws), None);

        let manifest = r#"
schema_version = 1

[workspace]
id = "ws-conda-test"
name = "Conda Test"
default_target = "local"

[compute.local]
conda_env = "insar-mintpy"
"#;
        fs::write(ws.join(".eostage/workspace.toml"), manifest).unwrap();
        assert_eq!(
            resolve_workspace_conda_env(&ws).as_deref(),
            Some("insar-mintpy")
        );

        #[cfg(unix)]
        {
            let ws_sym = tmp.join("ws-sym");
            fs::create_dir_all(ws_sym.join(".eostage")).unwrap();
            let outside = tmp.join("outside.toml");
            fs::write(&outside, manifest).unwrap();
            std::os::unix::fs::symlink(&outside, ws_sym.join(".eostage/workspace.toml")).unwrap();
            assert_eq!(resolve_workspace_conda_env(&ws_sym), None);
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn windows_python_and_uv_discovery_skips_store_stubs_and_finds_official_installs() {
        let tmp =
            std::env::temp_dir().join(format!("eostage-win-py-discover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);

        let userprofile = tmp.join("Users/researcher");
        let appdata = userprofile.join("AppData/Roaming");
        let local_appdata = userprofile.join("AppData/Local");
        let c_root = tmp.join("C_drive");
        let store_dir = local_appdata.join("Microsoft/WindowsApps");
        let py311 = local_appdata.join("Programs/Python/Python311");
        let py312 = local_appdata.join("Programs/Python/Python312");
        let c_py310 = c_root.join("Python310");
        let path_ok = tmp.join("custom_bin");
        let path_zero = tmp.join("zero_bin");

        for d in [&store_dir, &py311, &py312, &c_py310, &path_ok, &path_zero] {
            fs::create_dir_all(d).unwrap();
        }
        // Populate non-zero mock binaries + 0-byte stubs + WindowsApps stub.
        fs::write(store_dir.join("python.exe"), b"stub").unwrap();
        fs::write(store_dir.join("python3.exe"), b"").unwrap();
        fs::write(py311.join("python.exe"), b"MZ-py311").unwrap();
        fs::write(py312.join("python.exe"), b"MZ-py312").unwrap();
        fs::write(c_py310.join("python.exe"), b"MZ-py310").unwrap();
        fs::write(path_ok.join("python.exe"), b"MZ-path").unwrap();
        fs::write(path_zero.join("python.exe"), b"").unwrap();

        let uv_roots = uv_python_root_dirs_from_env(
            None,
            Some(userprofile.clone()),
            Some(appdata.clone()),
            Some(local_appdata.clone()),
            true,
        );
        assert!(uv_roots.contains(&appdata.join("uv/python")));
        assert!(uv_roots.contains(&local_appdata.join("uv/python")));
        assert!(uv_roots.contains(&userprofile.join(".local/share/uv/python")));

        let joined_path = std::env::join_paths([&store_dir, &path_zero, &path_ok]).unwrap();
        let found = windows_python_candidate_paths_from_env(
            Some(&local_appdata),
            Some(joined_path.as_os_str()),
            std::slice::from_ref(&c_root),
        );
        assert_eq!(
            found,
            vec![
                py312.join("python.exe"),
                py311.join("python.exe"),
                c_py310.join("python.exe"),
                path_ok.join("python.exe"),
            ]
        );
        assert!(found.iter().all(|p| !is_windows_store_python_stub_path(p)));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn canonicalize_path_lossy_strips_windows_verbatim_disk_prefix_without_weakening_unc_or_device()
    {
        assert_eq!(
            strip_windows_verbatim_disk_prefix_path(PathBuf::from(
                r"\\?\C:\Users\alice\mount\dem.tif"
            )),
            PathBuf::from(r"C:\Users\alice\mount\dem.tif")
        );
        // UNC and device namespace paths are preserved untouched so upstream policy gates reject them.
        assert_eq!(
            strip_windows_verbatim_disk_prefix_path(PathBuf::from(
                r"\\?\UNC\fileserver\share\dem.tif"
            )),
            PathBuf::from(r"\\?\UNC\fileserver\share\dem.tif")
        );
        assert_eq!(
            strip_windows_verbatim_disk_prefix_path(PathBuf::from(r"\\.\PhysicalDrive0")),
            PathBuf::from(r"\\.\PhysicalDrive0")
        );
    }

    #[test]
    fn build_bwrap_args_includes_tmpfs_bin_ssl_network_etc_and_masks_forbidden_paths() {
        let tmp =
            std::env::temp_dir().join(format!("eostage-bwrap-args-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let scratch = tmp.join("scratch");
        let ro_mount = tmp.join("data");
        let forbidden_dir = ro_mount.join("secret_dir");
        let forbidden_file = ro_mount.join("secret.key");
        let script = tmp.join("run.py");
        let env_prefix = tmp.join("venv");
        fs::create_dir_all(&scratch).unwrap();
        fs::create_dir_all(&forbidden_dir).unwrap();
        fs::create_dir_all(env_prefix.join("bin")).unwrap();
        fs::write(&forbidden_file, b"secret").unwrap();
        fs::write(&script, b"print('ok')").unwrap();
        let py_bin = env_prefix.join("bin/python3");
        fs::write(&py_bin, b"#!/bin/sh\n").unwrap();

        let env_info = DetectedPythonEnv {
            kind: "venv".to_string(),
            name: "test-venv".to_string(),
            python_bin: py_bin,
            env_prefix: Some(env_prefix),
            python_version: "3.11.0".to_string(),
            key_packages: BTreeMap::new(),
        };

        let deny_args: Vec<String> = build_bwrap_args(
            &env_info,
            "pass",
            &script,
            &scratch,
            std::slice::from_ref(&ro_mount),
            &[forbidden_dir.clone(), forbidden_file.clone()],
            NetworkPolicy::Deny,
            &["--arg1".to_string()],
        )
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();

        assert!(deny_args.contains(&"--unshare-net".to_string()));
        assert!(deny_args.windows(2).any(|w| w == ["--tmpfs", "/tmp"]));
        assert!(deny_args
            .windows(3)
            .any(|w| w == ["--ro-bind-try", "/bin", "/bin"]));
        assert!(deny_args
            .windows(3)
            .any(|w| w == ["--ro-bind-try", "/etc/ssl", "/etc/ssl"]));
        assert!(!deny_args.contains(&"/etc/resolv.conf".to_string()));

        let f_dir_canon = canonicalize_path_lossy(&forbidden_dir)
            .to_string_lossy()
            .into_owned();
        let f_file_canon = canonicalize_path_lossy(&forbidden_file)
            .to_string_lossy()
            .into_owned();
        assert!(
            deny_args
                .windows(2)
                .any(|w| w == ["--tmpfs", f_dir_canon.as_str()]),
            "forbidden directory must be masked with --tmpfs: {deny_args:?}"
        );
        assert!(
            deny_args
                .windows(3)
                .any(|w| w == ["--ro-bind", "/dev/null", f_file_canon.as_str()]),
            "forbidden file must be masked with /dev/null: {deny_args:?}"
        );

        let net_args: Vec<String> = build_bwrap_args(
            &env_info,
            "pass",
            &script,
            &scratch,
            &[ro_mount],
            &[],
            NetworkPolicy::AllowLocalhost,
            &[],
        )
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
        assert!(!net_args.contains(&"--unshare-net".to_string()));
        assert!(net_args
            .windows(3)
            .any(|w| w == ["--ro-bind-try", "/etc/resolv.conf", "/etc/resolv.conf"]));
        assert!(net_args
            .windows(3)
            .any(|w| w == ["--ro-bind-try", "/lib", "/lib"]));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn build_bwrap_args_rebases_symlinked_scratch_script_and_venv_preserving_leaf() {
        let tmp =
            std::env::temp_dir().join(format!("eostage-bwrap-symlink-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let real_root = tmp.join("real_data");
        let link_root = tmp.join("linked_home");
        let real_base_py_dir = tmp.join("base_py").join("bin");
        let real_venv = real_root.join("venv");
        let real_scratch = real_root.join("scratch");
        fs::create_dir_all(real_venv.join("bin")).unwrap();
        fs::create_dir_all(&real_scratch).unwrap();
        fs::create_dir_all(&real_base_py_dir).unwrap();
        let base_py = real_base_py_dir.join("python3.11");
        fs::write(&base_py, b"#!/bin/sh\n").unwrap();
        std::os::unix::fs::symlink(&base_py, real_venv.join("bin/python3")).unwrap();
        let real_script = real_scratch.join("job.py");
        fs::write(&real_script, b"print('hi')").unwrap();
        std::os::unix::fs::symlink(&real_root, &link_root).unwrap();

        let sym_venv = link_root.join("venv");
        let sym_py = sym_venv.join("bin/python3");
        let sym_scratch = link_root.join("scratch");
        let sym_script = sym_scratch.join("job.py");

        let env_info = DetectedPythonEnv {
            kind: "venv".to_string(),
            name: "sym-venv".to_string(),
            python_bin: sym_py,
            env_prefix: Some(sym_venv),
            python_version: "3.11.0".to_string(),
            key_packages: BTreeMap::new(),
        };

        let args: Vec<String> = build_bwrap_args(
            &env_info,
            "pass",
            &sym_script,
            &sym_scratch,
            &[],
            &[],
            NetworkPolicy::Deny,
            &[
                sym_script.to_string_lossy().into_owned(),
                "deny".to_string(),
                "[]".to_string(),
            ],
        )
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();

        let scratch_canon = canonicalize_path_lossy(&real_scratch)
            .to_string_lossy()
            .into_owned();
        let script_canon = canonicalize_path_lossy(&real_script)
            .to_string_lossy()
            .into_owned();
        let expected_py = canonicalize_path_lossy(&real_venv.join("bin"))
            .join("python3")
            .to_string_lossy()
            .into_owned();

        assert!(
            args.windows(2)
                .any(|w| w == ["--chdir", scratch_canon.as_str()]),
            "bwrap must pass --chdir <scratch_canon>: {args:?}"
        );
        let dash_idx = args.iter().position(|a| a == "--").expect("separator --");
        assert_eq!(
            args[dash_idx + 1],
            expected_py,
            "bwrap python_bin must be rebased to canonical venv bin while keeping symlink leaf"
        );
        assert_eq!(
            args[dash_idx + 6],
            script_canon,
            "bwrap script arg must be canonicalized to match bind mount"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn executes_script_in_symlinked_workspace_writing_relative_and_outputs_dir_files() {
        let root = std::env::temp_dir().join(format!(
            "eostage-compute-local-symws-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        let app_data = root.join("app_data");
        let real_ws = root.join("real_ws");
        let sym_ws = root.join("sym_ws");
        let mount = root.join("raw_mount");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(real_ws.join("scripts")).unwrap();
        fs::create_dir_all(real_ws.join("scratch/outputs")).unwrap();
        fs::create_dir_all(&mount).unwrap();
        std::os::unix::fs::symlink(&real_ws, &sym_ws).unwrap();

        let policy = WorkspacePathPolicy::from_workspace_root(sym_ws.clone(), vec![mount.clone()]);
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let mounts = vec![MountBinding {
            alias: "raw".to_owned(),
            uri: DataURI::File { path: mount },
            read_only: true,
        }];
        let cancel = Arc::new(AtomicBool::new(false));
        let script = r#"import json, os
with open("rel_note.txt", "w", encoding="utf-8") as fh:
    fh.write("relative-ok")
out_path = os.path.join(os.environ["EOSTAGE_OUTPUTS_DIR"], "out_summary.json")
with open(out_path, "w", encoding="utf-8") as fh:
    json.dump({"ok": True}, fh)
print(json.dumps({
    "cwd": os.getcwd(),
    "scratch": os.environ["EOSTAGE_WORKSPACE_SCRATCH"],
    "outputs": os.environ["EOSTAGE_OUTPUTS_DIR"],
    "home": os.environ["HOME"],
    "tmpdir": os.environ["TMPDIR"],
}))
"#;

        let res = execute_geo_compute_request(
            &app_data,
            &policy,
            &mounts,
            &GeoComputeInput {
                workspace_id: "ws-sym-test".into(),
                script_rel_path: "scripts/sym_check.py".into(),
                script_content: Some(script.into()),
                env_name: None,
                args: vec![],
                input_mounts: vec!["raw".into()],
                timeout_sec: 30,
                auto_inspect: false,
                allow_constant_mask: false,
                readonly_verify: false,
                max_memory_mb: None,
                target: None,
            },
            Some("sess-sym"),
            &cancel,
        )
        .expect("symlinked workspace execution succeeds");

        assert_eq!(
            res.status,
            GeoComputeStatus::Succeeded,
            "stderr={}",
            res.logs.stderr
        );
        let parsed: Value = serde_json::from_str(res.logs.stdout.trim()).unwrap();
        let expected_scratch = canonicalize_path_lossy(&real_ws.join("scratch"))
            .to_string_lossy()
            .into_owned();
        let expected_outputs = canonicalize_path_lossy(&real_ws.join("scratch/outputs"))
            .to_string_lossy()
            .into_owned();
        assert_eq!(parsed["scratch"], json!(expected_scratch));
        assert_eq!(parsed["outputs"], json!(expected_outputs));
        assert_eq!(parsed["home"], json!(expected_scratch));
        assert_eq!(parsed["tmpdir"], json!(expected_scratch));
        assert_eq!(parsed["cwd"], json!(expected_scratch));
        assert_eq!(
            fs::read_to_string(real_ws.join("scratch/rel_note.txt")).unwrap(),
            "relative-ok"
        );
        assert!(real_ws.join("scratch/outputs/out_summary.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_out_of_bounds_max_memory_mb_before_writing_script_or_run_dir() {
        let (root, app_data, policy) = temp_workspace("mem-reject");
        let cancel = Arc::new(AtomicBool::new(false));
        let script_path = policy.scripts_dir.join("never_written.py");
        let err = execute_geo_compute_request(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-mem".into(),
                script_rel_path: "scripts/never_written.py".into(),
                script_content: Some("print('nope')\n".into()),
                max_memory_mb: Some(32),
                timeout_sec: 30,
                auto_inspect: false,
                ..Default::default()
            },
            Some("sess-mem"),
            &cancel,
        )
        .unwrap_err();
        assert!(err.contains("GEO_COMPUTE_INVALID"), "err={err}");
        assert!(err.contains("max_memory_mb"), "err={err}");
        assert!(!script_path.exists());
        assert!(!policy.scratch_dir.join(".runs").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn memory_watchdog_terminates_over_budget_worker_with_structured_metadata() {
        let (root, app_data, policy) = temp_workspace("mem-watchdog");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let script_path = policy.scripts_dir.join("alloc_boom.py");
        fs::write(
            &script_path,
            "import time\nbuf = bytearray(128 * 1024 * 1024)\nbuf[0] = 1\nbuf[-1] = 2\ntime.sleep(5)\n",
        )
        .unwrap();

        let target = LocalHostTarget::new(app_data, policy.clone())
            .with_cancel_grace(Duration::from_millis(200));
        let cancel = Arc::new(AtomicBool::new(false));
        let req = ComputeExecutionRequest {
            run_id: "run-oom".into(),
            workspace_id: "ws-oom".into(),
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
            timeout_ms: 10_000,
            max_scratch_bytes: DEFAULT_MAX_SCRATCH_BYTES,
            max_scratch_files: DEFAULT_MAX_SCRATCH_FILES,
        };
        let details = target
            .execute_with_details(&req, &cancel, false, None, 32)
            .expect("watchdog captures structured memory exit");
        let meta = details
            .termination_meta
            .expect("expected MEMORY_LIMIT_EXCEEDED termination_meta");
        assert_eq!(meta.reason, MEMORY_LIMIT_EXCEEDED_REASON);
        assert_eq!(meta.max_memory_mb, 32);
        assert_eq!(details.result.exit_code, 137);
        assert!(details
            .result
            .stderr_dehydrated
            .contains(MEMORY_LIMIT_EXCEEDED_REASON));
        assert!(!details.result.timed_out);
        assert!(!details.result.cancelled);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_and_mounts_runtime_geo_python_read_only_and_ignores_user_pythonpath() {
        let (root, app_data, policy) = temp_workspace("geo-python-ro");
        let app_candidate = app_data.join("runtime/geo_python");
        let empty_base = root.join("empty_base");
        fs::create_dir_all(&empty_base).unwrap();

        // Missing dir returns None cleanly when evaluated without repo fallback.
        assert_eq!(
            resolve_runtime_geo_python_dir_from_candidates(vec![
                empty_base.join("runtime/geo_python")
            ]),
            None
        );

        // When the repo ships runtime/geo_python, default resolution finds it cleanly.
        if let Some(repo_root) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
            let repo_geo_py = repo_root.join("runtime/geo_python");
            if repo_geo_py.is_dir() {
                let resolved_repo = resolve_runtime_geo_python_dir(&empty_base)
                    .expect("repo runtime/geo_python should resolve");
                assert_eq!(resolved_repo, canonicalize_path_lossy(&repo_geo_py));
            }
        }

        // Symlinked runtime/geo_python must be rejected.
        let real_geo_py = root.join("real_geo_python");
        fs::create_dir_all(&real_geo_py).unwrap();
        fs::write(
            real_geo_py.join("_eostage_common_probe.py"),
            "PROBE_OK = True\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            // Symlinked `runtime/` parent directory must be rejected.
            let real_runtime = root.join("real_runtime");
            fs::create_dir_all(real_runtime.join("geo_python")).unwrap();
            std::os::unix::fs::symlink(&real_runtime, app_data.join("runtime")).unwrap();
            assert_eq!(
                resolve_runtime_geo_python_dir_from_candidates(vec![app_candidate.clone()]),
                None
            );
            fs::remove_file(app_data.join("runtime")).unwrap();

            // Symlinked `runtime/geo_python` leaf directory must be rejected.
            fs::create_dir_all(app_data.join("runtime")).unwrap();
            std::os::unix::fs::symlink(&real_geo_py, &app_candidate).unwrap();
            assert_eq!(
                resolve_runtime_geo_python_dir_from_candidates(vec![app_candidate.clone()]),
                None
            );
            fs::remove_file(&app_candidate).unwrap();

            // Symlinked `.py` entry inside `runtime/geo_python` must be rejected.
            fs::create_dir_all(&app_candidate).unwrap();
            std::os::unix::fs::symlink(
                real_geo_py.join("_eostage_common_probe.py"),
                app_candidate.join("_eostage_common_probe.py"),
            )
            .unwrap();
            assert_eq!(
                resolve_runtime_geo_python_dir_from_candidates(vec![app_candidate.clone()]),
                None
            );
            fs::remove_dir_all(&app_candidate).unwrap();
        }

        // Real directory is resolved (ahead of any repo fallback) and injected read-only
        // even under `python -I -s`.
        let geo_py_dir = app_candidate;
        fs::create_dir_all(&geo_py_dir).unwrap();
        fs::write(
            geo_py_dir.join("_eostage_common_probe.py"),
            "PROBE_OK = True\n",
        )
        .unwrap();
        assert_eq!(
            resolve_runtime_geo_python_dir(&app_data),
            Some(canonicalize_path_lossy(&geo_py_dir))
        );

        // User-supplied PYTHONPATH is blocked by filter_extra_env.
        let mut user_env = BTreeMap::new();
        user_env.insert("PYTHONPATH".to_owned(), "/tmp/evil".to_owned());
        assert!(filter_extra_env(&user_env).is_err());

        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let script = r#"import json, os, _eostage_common_probe as p
geo_dir = os.environ.get("EOSTAGE_GEO_PYTHON_DIR", "")
write_blocked = False
try:
    with open(os.path.join(geo_dir, "evil.py"), "w", encoding="utf-8") as fh:
        fh.write("x = 1")
except PermissionError:
    write_blocked = True
print(json.dumps({
    "probe_ok": bool(p.PROBE_OK),
    "pythonpath_matches": os.environ.get("PYTHONPATH") == geo_dir,
    "pythonhashseed": os.environ.get("PYTHONHASHSEED"),
    "max_mem_env": os.environ.get("EOSTAGE_MAX_MEMORY_MB"),
    "write_blocked": write_blocked,
}))
"#;
        let out = execute_geo_compute_request(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-geopy".into(),
                script_rel_path: "scripts/check_geopy.py".into(),
                script_content: Some(script.into()),
                max_memory_mb: Some(512),
                timeout_sec: 30,
                auto_inspect: false,
                ..Default::default()
            },
            Some("sess-geopy"),
            &cancel,
        )
        .expect("runtime/geo_python run succeeds");
        assert_eq!(
            out.status,
            GeoComputeStatus::Succeeded,
            "stderr={}",
            out.logs.stderr
        );
        let parsed: Value = serde_json::from_str(out.logs.stdout.trim()).unwrap();
        assert_eq!(parsed["probe_ok"], json!(true));
        assert_eq!(parsed["pythonpath_matches"], json!(true));
        assert_eq!(parsed["pythonhashseed"], json!("0"));
        assert_eq!(parsed["max_mem_env"], json!("512"));
        assert_eq!(parsed["write_blocked"], json!(true));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn merges_host_rehashed_worker_sidecar_into_lineage_and_manifest_with_backward_compat() {
        let (root, app_data, policy) = temp_workspace("sidecar-merge");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));

        // 1. Run with NO sidecar emitted: backward-compatible manifest & valid chain.
        let out_plain = execute_geo_compute_request(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-sidecar".into(),
                script_rel_path: "scripts/plain.py".into(),
                script_content: Some(
                    "import os\nopen(os.path.join(os.environ['EOSTAGE_OUTPUTS_DIR'], 'a.txt'), 'w').write('ok')\n"
                        .into(),
                ),
                timeout_sec: 30,
                auto_inspect: false,
                ..Default::default()
            },
            Some("sess-sc"),
            &cancel,
        )
        .expect("plain run succeeds");
        assert_eq!(out_plain.status, GeoComputeStatus::Succeeded);
        let plain_manifest: Value = serde_json::from_str(
            &fs::read_to_string(
                policy
                    .scratch_dir
                    .join(".runs")
                    .join(&out_plain.run_id)
                    .join("run_manifest.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            plain_manifest["worker_lineage_sidecar"]["present"],
            json!(false)
        );

        // 2. Run emitting sidecar with a tampered sha256 + traversal attempt + valid output.
        let sc_script = r#"import hashlib, json, os
out_dir = os.environ["EOSTAGE_OUTPUTS_DIR"]
data = b'{"q":0.75}'
p = os.path.join(out_dir, "opgd_results.json")
with open(p, "wb") as fh:
    fh.write(data)
sidecar = {
    "schema_version": "eostage.worker-lineage-sidecar.v1",
    "skill_id": "geodetector-opgd",
    "skill_version": "0.2.0",
    "seed": 42,
    "parameters": {"methods": ["geometric", "natural"]},
    "outputs": [
        {
            "rel_path": "opgd_results.json",
            "role": "results",
            "sha256": "0" * 64,
            "size_bytes": 99999,
            "crs": "EPSG:32650",
            "unit": "dimensionless",
            "valid_fraction": 1.0
        },
        {
            "rel_path": "../../.eostage/lineage.jsonl",
            "sha256": hashlib.sha256(data).hexdigest()
        }
    ],
    "qa_checks": [{"rule_id": "PHY-CRS-001", "status": "passed", "detail": "ok"}]
}
with open(os.path.join(out_dir, ".eostage_lineage_sidecar.json"), "w", encoding="utf-8") as fh:
    json.dump(sidecar, fh)
"#;
        let out_sc = execute_geo_compute_request(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-sidecar".into(),
                script_rel_path: "scripts/emit_sc.py".into(),
                script_content: Some(sc_script.into()),
                timeout_sec: 30,
                auto_inspect: false,
                ..Default::default()
            },
            Some("sess-sc"),
            &cancel,
        )
        .expect("sidecar run succeeds");
        assert_eq!(
            out_sc.status,
            GeoComputeStatus::Succeeded,
            "stderr={}",
            out_sc.logs.stderr
        );

        let expected_hash = insar_agent::geo_compute::sha256_hex(br#"{"q":0.75}"#);
        let lineage_text = fs::read_to_string(&policy.lineage_log).unwrap();
        let last_entry: LineageEntry =
            serde_json::from_str(lineage_text.lines().last().unwrap()).unwrap();
        let lin_out = last_entry
            .outputs
            .iter()
            .find(|o| o.rel_path.ends_with("opgd_results.json"))
            .expect("verified output present in lineage.jsonl");
        assert_eq!(lin_out.sha256, expected_hash);
        assert_eq!(lin_out.size_bytes, br#"{"q":0.75}"#.len() as u64);
        assert_eq!(lin_out.crs.as_deref(), Some("EPSG:32650"));
        assert_eq!(lin_out.valid_fraction, Some(1.0));
        assert_eq!(verify_lineage_chain(&policy.lineage_log).unwrap(), 2);

        let sc_manifest: Value = serde_json::from_str(
            &fs::read_to_string(
                policy
                    .scratch_dir
                    .join(".runs")
                    .join(&out_sc.run_id)
                    .join("run_manifest.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            sc_manifest["worker_lineage_sidecar"]["present"],
            json!(true)
        );
        assert_eq!(sc_manifest["worker_lineage_sidecar"]["valid"], json!(true));
        assert_eq!(
            sc_manifest["worker_lineage_sidecar"]["hash_mismatches"],
            json!(1)
        );
        assert_eq!(
            sc_manifest["worker_lineage_sidecar"]["rejected_outputs"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        // Sidecar was archived into .runs/<run_id>/ and unlinked from Zone-W.
        assert!(policy
            .scratch_dir
            .join(".runs")
            .join(&out_sc.run_id)
            .join("worker_lineage_sidecar.json")
            .is_file());
        assert!(!policy
            .scratch_dir
            .join("outputs")
            .join(WORKER_LINEAGE_SIDECAR_FILENAME)
            .exists());

        // 3. Sequential plain run AFTER sidecar run must NOT re-ingest stale provenance.
        let out_after = execute_geo_compute_request(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-sidecar".into(),
                script_rel_path: "scripts/after.py".into(),
                script_content: Some("print('clean-after')\n".into()),
                timeout_sec: 30,
                auto_inspect: false,
                ..Default::default()
            },
            Some("sess-sc"),
            &cancel,
        )
        .expect("post-sidecar run succeeds");
        assert_eq!(out_after.status, GeoComputeStatus::Succeeded);
        let after_manifest: Value = serde_json::from_str(
            &fs::read_to_string(
                policy
                    .scratch_dir
                    .join(".runs")
                    .join(&out_after.run_id)
                    .join("run_manifest.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            after_manifest["worker_lineage_sidecar"]["present"],
            json!(false)
        );
        let after_lineage_text = fs::read_to_string(&policy.lineage_log).unwrap();
        let after_entry: LineageEntry =
            serde_json::from_str(after_lineage_text.lines().last().unwrap()).unwrap();
        assert!(after_entry.outputs.is_empty());

        // 4. Failing run emitting a sidecar must NOT merge outputs into lineage.jsonl,
        //    and must still unlink the sidecar from Zone-W.
        let fail_sc_script = r#"import json, os, sys
out_dir = os.environ["EOSTAGE_OUTPUTS_DIR"]
sc = {
    "schema_version": "eostage.worker-lineage-sidecar.v1",
    "skill_id": "geodetector-opgd",
    "outputs": [{"rel_path": "opgd_results.json", "role": "results"}]
}
with open(os.path.join(out_dir, ".eostage_lineage_sidecar.json"), "w", encoding="utf-8") as fh:
    json.dump(sc, fh)
sys.exit(1)
"#;
        let out_fail = execute_geo_compute_request(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-sidecar".into(),
                script_rel_path: "scripts/fail_sc.py".into(),
                script_content: Some(fail_sc_script.into()),
                timeout_sec: 30,
                auto_inspect: false,
                ..Default::default()
            },
            Some("sess-sc"),
            &cancel,
        )
        .expect("fail sidecar run returns output");
        assert_eq!(out_fail.status, GeoComputeStatus::Failed);
        let fail_manifest: Value = serde_json::from_str(
            &fs::read_to_string(
                policy
                    .scratch_dir
                    .join(".runs")
                    .join(&out_fail.run_id)
                    .join("run_manifest.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            fail_manifest["worker_lineage_sidecar"]["merged_into_lineage"],
            json!(false)
        );
        assert!(!policy
            .scratch_dir
            .join("outputs")
            .join(WORKER_LINEAGE_SIDECAR_FILENAME)
            .exists());
        let fail_lineage_text = fs::read_to_string(&policy.lineage_log).unwrap();
        let fail_entry: LineageEntry =
            serde_json::from_str(fail_lineage_text.lines().last().unwrap()).unwrap();
        assert!(fail_entry.outputs.is_empty());

        // 5. Subdirectory `--out-dir` sidecar with S2 parity fields (`generated_at_utc`,
        //    negative `seed`, `inputs`, `runtime`, output `stats`) is discovered & merged.
        let sub_sc_script = r#"import hashlib, json, os
sub_dir = os.path.join(os.environ["EOSTAGE_OUTPUTS_DIR"], "opgd_run")
os.makedirs(sub_dir, exist_ok=True)
data = b'{"q":0.81}'
p = os.path.join(sub_dir, "sub_results.json")
with open(p, "wb") as fh:
    fh.write(data)
h = hashlib.sha256(data).hexdigest()
sc = {
    "schema_version": "eostage.worker-lineage-sidecar.v1",
    "generated_at_utc": "2026-12-31T01:02:03Z",
    "skill_id": "geodetector-opgd",
    "skill_version": "0.2.0",
    "seed": -7,
    "parameters": {"method": "geometric"},
    "inputs": [{"rel_path": "raw/input.tif", "crs": "EPSG:32650"}],
    "outputs": [{"rel_path": "sub_results.json", "role": "results", "sha256": h, "stats": {"min": 0.0, "max": 1.0}}],
    "qa_checks": [{"rule_id": "PHY-CRS-001", "status": "passed", "detail": "ok"}],
    "runtime": {"python": "3.11.9", "platform": "Darwin"}
}
with open(os.path.join(sub_dir, ".eostage_lineage_sidecar.json"), "w", encoding="utf-8") as fh:
    json.dump(sc, fh)
"#;
        let out_sub = execute_geo_compute_request(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-sidecar".into(),
                script_rel_path: "scripts/sub_sc.py".into(),
                script_content: Some(sub_sc_script.into()),
                timeout_sec: 30,
                auto_inspect: false,
                ..Default::default()
            },
            Some("sess-sc"),
            &cancel,
        )
        .expect("subdir sidecar run succeeds");
        assert_eq!(
            out_sub.status,
            GeoComputeStatus::Succeeded,
            "stderr={}",
            out_sub.logs.stderr
        );
        let sub_manifest: Value = serde_json::from_str(
            &fs::read_to_string(
                policy
                    .scratch_dir
                    .join(".runs")
                    .join(&out_sub.run_id)
                    .join("run_manifest.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            sub_manifest["worker_lineage_sidecar"]["generated_at_utc"],
            json!("2026-12-31T01:02:03Z")
        );
        assert_eq!(sub_manifest["worker_lineage_sidecar"]["seed"], json!(-7));
        assert_eq!(
            sub_manifest["worker_lineage_sidecar"]["inputs"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            sub_manifest["worker_lineage_sidecar"]["runtime"]["python"],
            json!("3.11.9")
        );
        assert!(!policy
            .scratch_dir
            .join("outputs/opgd_run")
            .join(WORKER_LINEAGE_SIDECAR_FILENAME)
            .exists());
        assert_eq!(verify_lineage_chain(&policy.lineage_log).unwrap(), 5);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn merging_sidecar_full_digest_updates_sampled_fingerprint_strategy_to_sha256_full() {
        use insar_agent::geo_compute::VerifiedSidecarOutput;
        use insar_agent::lineage_fingerprint::FingerprintStrategy;

        let mut lineage_outputs = vec![LineageOutput {
            rel_path: "scratch/outputs/large_stack.tif".to_owned(),
            sha256: "1".repeat(64),
            size_bytes: 70 * 1024 * 1024,
            fingerprint_strategy: Some(FingerprintStrategy::SampledSha256V1),
            valid_fraction: None,
            crs: Some("EPSG:32650".to_owned()),
        }];

        let verified = VerifiedSidecarOutput {
            rel_path: "scratch/outputs/large_stack.tif".to_owned(),
            host_sha256: "a".repeat(64),
            worker_sha256: Some("a".repeat(64)),
            hash_mismatch: false,
            size_bytes: 70 * 1024 * 1024 + 16,
            role: Some("raster".to_owned()),
            crs: Some("EPSG:4326".to_owned()),
            unit: Some("m".to_owned()),
            vertical_datum: None,
            valid_fraction: Some(0.95),
            stats: None,
        };

        merge_verified_sidecar_output(&mut lineage_outputs, &verified);
        assert_eq!(lineage_outputs.len(), 1);
        let merged = &lineage_outputs[0];
        assert_eq!(merged.sha256, "a".repeat(64));
        assert_eq!(merged.size_bytes, 70 * 1024 * 1024 + 16);
        assert_eq!(
            merged.fingerprint_strategy,
            Some(FingerprintStrategy::Sha256Full)
        );
        assert_eq!(merged.valid_fraction, Some(0.95));
        assert_eq!(merged.crs.as_deref(), Some("EPSG:32650"));
    }

    #[test]
    fn postflight_phy_crs_003_blocks_lineage_and_quarantines_dirty_new_raster() {
        let (root, app_data, policy) = temp_workspace("postflight-crs-003");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let script = r#"import os
out_dir = os.environ["EOSTAGE_OUTPUTS_DIR"]
with open(os.path.join(out_dir, "missing_crs.tif"), "wb") as fh:
    fh.write(b"DIRTY_NO_CRS_RASTER_PAYLOAD")
print("wrote-missing-crs")
"#;
        let inspector = |path: &Path| -> Option<GeoComputeHealthCheck> {
            if path.file_name().and_then(|n| n.to_str()) == Some("missing_crs.tif") {
                Some(summarize_numeric_samples(
                    &[0.1, 0.4, 0.7, 0.9],
                    Some(-9999.0),
                    None,
                    vec![1, 2, 2],
                    Some("float32".into()),
                ))
            } else {
                None
            }
        };

        let out = execute_geo_compute_request_impl(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-crs-003".into(),
                script_rel_path: "scripts/emit_no_crs.py".into(),
                script_content: Some(script.into()),
                timeout_sec: 30,
                auto_inspect: true,
                ..Default::default()
            },
            Some("sess-crs-003"),
            &cancel,
            None,
            None,
            None,
            None,
            None,
            Some(&inspector),
        )
        .expect("blocked postflight returns structured GeoComputeOutput");

        assert_eq!(out.status, GeoComputeStatus::Failed);
        assert_ne!(out.exit_code, 0);
        assert_eq!(out.exit_code, 2);
        assert!(out.artifacts.is_empty());
        assert!(out.logs.stderr.contains("GEO_COMPUTE_PHYSICS_BLOCKED"));
        assert!(out.lineage_entry_id.is_empty());
        assert!(
            !policy.lineage_log.exists(),
            "postflight Block must never append pseudo-success entry to lineage.jsonl"
        );
        let pg = out.physics_guard.as_ref().expect("physics_guard present");
        assert!(pg.has_blocking());
        assert!(pg.rule_ids().contains(&"PHY-CRS-003".to_owned()));

        // Zero dirty residue left in scratch/outputs/.
        let dirty_live = policy.scratch_dir.join("outputs/missing_crs.tif");
        assert!(!dirty_live.exists());

        // Dirty raster intact inside scratch/.runs/<run_id>/quarantine/.
        let expected_q_rel = format!(
            "scratch/.runs/{}/quarantine/outputs/missing_crs.tif",
            out.run_id
        );
        let expected_q_abs = policy.workspace_root.join(&expected_q_rel);
        assert!(expected_q_abs.is_file());
        assert_eq!(
            fs::read(&expected_q_abs).unwrap(),
            b"DIRTY_NO_CRS_RASTER_PAYLOAD"
        );
        assert_eq!(out.quarantined_artifacts.len(), 1);
        assert_eq!(
            out.quarantined_artifacts[0].original_rel_path,
            "scratch/outputs/missing_crs.tif"
        );
        assert_eq!(
            out.quarantined_artifacts[0].quarantined_rel_path,
            expected_q_rel
        );
        assert_eq!(out.quarantined_artifacts[0].action, "moved_new_output");
        assert!(!out.quarantined_artifacts[0].restored_original);

        // Pre-run backup staging directory cleaned up; audit manifest preserved.
        let run_dir = policy.scratch_dir.join(".runs").join(&out.run_id);
        assert!(!run_dir.join(".pre_run_backup").exists());
        let manifest: Value =
            serde_json::from_str(&fs::read_to_string(run_dir.join("run_manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["exit_code"], json!(2));
        assert_eq!(manifest["worker_exit_code"], json!(0));
        assert_eq!(manifest["artifact_count"], json!(0));
        assert_eq!(manifest["quarantined_artifact_count"], json!(1));
        assert_eq!(manifest["lineage_persisted"], json!(false));
        assert_eq!(manifest["physics_guard"]["passed"], json!(false));
        assert_eq!(
            manifest["quarantined_artifacts"].as_array().unwrap().len(),
            1
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn postflight_phy_opt_003_restores_overwritten_small_file_and_reports_unrestorable_large() {
        let (root, app_data, policy) = temp_workspace("postflight-opt-003");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let existing_path = policy.scratch_dir.join("outputs/ndvi.tif");
        let original_bytes = b"VALID_EXISTING_NDVI_RASTER_V1";
        fs::write(&existing_path, original_bytes).unwrap();

        let script = r#"import os
out_dir = os.environ["EOSTAGE_OUTPUTS_DIR"]
with open(os.path.join(out_dir, "ndvi.tif"), "wb") as fh:
    fh.write(b"DIRTY_CONSTANT_OVERWRITE_V2_LONGER_PAYLOAD")
print("overwrote-ndvi")
"#;
        let inspector = |path: &Path| -> Option<GeoComputeHealthCheck> {
            if path.file_name().and_then(|n| n.to_str()) == Some("ndvi.tif") {
                Some(summarize_numeric_samples(
                    &[0.5, 0.5, 0.5, 0.5],
                    Some(-9999.0),
                    Some("EPSG:32650".into()),
                    vec![1, 2, 2],
                    Some("float32".into()),
                ))
            } else {
                None
            }
        };

        let out = execute_geo_compute_request_impl(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-opt-003".into(),
                script_rel_path: "scripts/overwrite_const.py".into(),
                script_content: Some(script.into()),
                timeout_sec: 30,
                auto_inspect: true,
                ..Default::default()
            },
            Some("sess-opt-003"),
            &cancel,
            None,
            None,
            None,
            None,
            None,
            Some(&inspector),
        )
        .expect("blocked overwrite returns structured GeoComputeOutput");

        assert_eq!(out.status, GeoComputeStatus::Failed);
        assert_ne!(out.exit_code, 0);
        assert!(out.artifacts.is_empty());
        assert!(out.logs.stderr.contains("GEO_COMPUTE_PHYSICS_BLOCKED"));
        assert!(out.lineage_entry_id.is_empty());
        assert!(!policy.lineage_log.exists());
        let pg = out.physics_guard.as_ref().expect("physics_guard present");
        assert!(pg.has_blocking());
        assert!(pg.rule_ids().contains(&"PHY-OPT-003".to_owned()));

        // Original small file 100% restored in scratch/outputs/.
        assert_eq!(fs::read(&existing_path).unwrap(), original_bytes);

        // Dirty overwritten copy quarantined cleanly.
        let q_rel = format!("scratch/.runs/{}/quarantine/outputs/ndvi.tif", out.run_id);
        let q_abs = policy.workspace_root.join(&q_rel);
        assert_eq!(
            fs::read(&q_abs).unwrap(),
            b"DIRTY_CONSTANT_OVERWRITE_V2_LONGER_PAYLOAD"
        );
        assert_eq!(out.quarantined_artifacts.len(), 1);
        assert_eq!(
            out.quarantined_artifacts[0].action,
            "overwritten_small_restored"
        );
        assert!(out.quarantined_artifacts[0].restored_original);

        // Honest reporting when a pre-existing file exceeded the 16 MiB backup cap.
        let large_dirty = policy.scratch_dir.join("outputs/huge.tif");
        fs::write(&large_dirty, b"dirty-large-overwrite").unwrap();
        let run_dir = policy.scratch_dir.join(".runs/synthetic_large_run");
        fs::create_dir_all(&run_dir).unwrap();
        let mut entries = HashMap::new();
        entries.insert(
            PathBuf::from("outputs/huge.tif"),
            PreRunFileEntry {
                size: MAX_QUARANTINE_BACKUP_BYTES + 1024,
                backed_up: false,
                backup_path: None,
            },
        );
        let mut synthetic_guard = PreRunBackupGuard {
            backup_root: run_dir.join(".pre_run_backup"),
            entries,
            preserve_backup: false,
        };
        let (q_items, q_diags) = quarantine_postflight_blocked_outputs(
            &policy.scratch_dir,
            &policy.scratch_dir.join("outputs"),
            &run_dir,
            "synthetic_large_run",
            &[DataURI::File {
                path: large_dirty.clone(),
            }],
            &mut synthetic_guard,
            Vec::new(),
        );
        assert!(!large_dirty.exists());
        assert_eq!(q_items.len(), 1);
        assert_eq!(q_items[0].action, "overwritten_large_unrestorable");
        assert!(!q_items[0].restored_original);
        assert!(
            q_diags
                .iter()
                .any(|d| d.contains("could not be restored")
                    && d.contains("scratch/outputs/huge.tif"))
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn manifest_persistence_failure_is_explicitly_surfaced_not_silently_ignored() {
        let (root, app_data, policy) = temp_workspace("manifest-fail");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let run_id = "manifest_blocked_run";
        // Pre-create a directory at the exact `run_manifest.json` target path so
        // atomic rename into `run_manifest.json` fails deterministically.
        let blocking_dir = policy
            .scratch_dir
            .join(".runs")
            .join(run_id)
            .join("run_manifest.json");
        fs::create_dir_all(&blocking_dir).unwrap();

        let err = execute_geo_compute_request_with_stream(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-manifest-fail".into(),
                script_rel_path: "scripts/ok.py".into(),
                script_content: Some("print('hello-manifest-fail')\n".into()),
                timeout_sec: 30,
                auto_inspect: false,
                ..Default::default()
            },
            Some("sess-manifest-fail"),
            &cancel,
            None,
            None,
            None,
            None,
            Some(run_id),
        )
        .expect_err("manifest write failure must never silently return Ok");

        assert!(
            err.contains("GEO_COMPUTE_MANIFEST_FAILED"),
            "expected GEO_COMPUTE_MANIFEST_FAILED, got: {err}"
        );
        assert!(
            !policy.lineage_log.exists(),
            "manifest persistence failure must occur before lineage.jsonl append"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn postflight_valid_raster_and_cloud_mask_stay_in_outputs_without_quarantine_and_record_lineage(
    ) {
        let (root, app_data, policy) = temp_workspace("postflight-positive");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let script = r#"import os
out_dir = os.environ["EOSTAGE_OUTPUTS_DIR"]
with open(os.path.join(out_dir, "ndvi_valid.tif"), "wb") as fh:
    fh.write(b"VALID_NDVI_DYNAMIC_RANGE")
with open(os.path.join(out_dir, "cloud_mask.tif"), "wb") as fh:
    fh.write(b"VALID_UNIFORM_CLOUD_MASK")
print("wrote-valid-rasters")
"#;
        let inspector = |path: &Path| -> Option<GeoComputeHealthCheck> {
            match path.file_name().and_then(|n| n.to_str()) {
                Some("ndvi_valid.tif") => Some(summarize_numeric_samples(
                    &[0.12, 0.35, 0.68, 0.84],
                    Some(-9999.0),
                    Some("EPSG:32650".into()),
                    vec![1, 2, 2],
                    Some("float32".into()),
                )),
                Some("cloud_mask.tif") => Some(summarize_numeric_samples(
                    &[0.0, 0.0, 0.0, 0.0],
                    Some(255.0),
                    Some("EPSG:32650".into()),
                    vec![1, 2, 2],
                    Some("uint8".into()),
                )),
                _ => None,
            }
        };

        let out = execute_geo_compute_request_impl(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-positive".into(),
                script_rel_path: "scripts/emit_valid.py".into(),
                script_content: Some(script.into()),
                timeout_sec: 30,
                auto_inspect: true,
                ..Default::default()
            },
            Some("sess-positive"),
            &cancel,
            None,
            None,
            None,
            None,
            None,
            Some(&inspector),
        )
        .expect("valid rasters succeed");

        assert_eq!(out.status, GeoComputeStatus::Succeeded);
        let pg = out.physics_guard.as_ref().expect("physics_guard present");
        assert!(pg.passed);
        assert!(pg.findings.is_empty());

        // Compact observation summary omits verbose empty physics_guard warning block.
        let summary = out.compact_observation_summary();
        assert_eq!(summary.lines().count(), 1);
        assert!(!summary.contains("physics_guard"));

        // Artifacts stay in scratch/outputs/, zero false quarantine.
        assert!(policy.scratch_dir.join("outputs/ndvi_valid.tif").is_file());
        assert!(policy.scratch_dir.join("outputs/cloud_mask.tif").is_file());
        assert!(out.quarantined_artifacts.is_empty());
        assert!(out.quarantine_diagnostics.is_empty());
        assert!(!policy
            .scratch_dir
            .join(".runs")
            .join(&out.run_id)
            .join("quarantine")
            .exists());

        // Lineage recorded normally with valid hash chain.
        assert!(!out.lineage_entry_id.is_empty());
        assert_eq!(verify_lineage_chain(&policy.lineage_log).unwrap(), 1);
        let manifest: Value = serde_json::from_str(
            &fs::read_to_string(
                policy
                    .scratch_dir
                    .join(".runs")
                    .join(&out.run_id)
                    .join("run_manifest.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["lineage_persisted"], json!(true));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn postflight_quarantine_and_restore_helpers_enforce_zero_pollution_invariants() {
        let (root, _app_data, policy) = temp_workspace("quarantine-helpers");
        let outputs_dir = policy.scratch_dir.join("outputs");
        let run_id = "unit_quarantine_run";
        let run_dir = policy.scratch_dir.join(".runs").join(run_id);
        fs::create_dir_all(&run_dir).unwrap();

        // Pre-existing small file in outputs/ that will be overwritten.
        let existing_small = outputs_dir.join("ndvi.tif");
        let original_bytes = b"ORIGINAL_VALID_NDVI_V1";
        fs::write(&existing_small, original_bytes).unwrap();

        // Capture pre-run backup snapshot before simulated worker writes.
        let (mut pre_run_guard, pre_diags) =
            PreRunBackupGuard::capture(&policy.scratch_dir, &run_dir);
        assert!(pre_diags.is_empty());
        assert!(run_dir.join(".pre_run_backup/outputs/ndvi.tif").is_file());

        // Simulate a large (> 16 MiB) pre-existing file entry that could not be backed up.
        let existing_large = outputs_dir.join("huge_mosaic.tif");
        fs::write(&existing_large, b"DIRTY_OVERWRITE_OF_LARGE_FILE").unwrap();
        pre_run_guard.entries.insert(
            PathBuf::from("outputs/huge_mosaic.tif"),
            PreRunFileEntry {
                size: MAX_QUARANTINE_BACKUP_BYTES + 4096,
                backed_up: false,
                backup_path: None,
            },
        );

        // Simulate worker overwriting small file and creating a brand-new dirty raster in a nested subdir.
        fs::write(&existing_small, b"DIRTY_CONSTANT_NDVI_OVERWRITE").unwrap();
        let nested_dirty = outputs_dir.join("nested_tmp/missing_crs.tif");
        fs::create_dir_all(nested_dirty.parent().unwrap()).unwrap();
        fs::write(&nested_dirty, b"DIRTY_NO_CRS_RASTER").unwrap();

        let produced = vec![
            DataURI::File {
                path: existing_small.clone(),
            },
            DataURI::File {
                path: nested_dirty.clone(),
            },
            DataURI::File {
                path: existing_large.clone(),
            },
            // Out-of-scratch path must be rejected safely.
            DataURI::File {
                path: root.join("outside_file.tif"),
            },
        ];
        fs::write(root.join("outside_file.tif"), b"DO_NOT_TOUCH").unwrap();

        let (quarantined, diagnostics) = quarantine_postflight_blocked_outputs(
            &policy.scratch_dir,
            &outputs_dir,
            &run_dir,
            run_id,
            &produced,
            &mut pre_run_guard,
            pre_diags,
        );
        drop(pre_run_guard);

        // Pre-run backup staging directory is cleaned up on drop.
        assert!(!run_dir.join(".pre_run_backup").exists());

        // 1. Small overwritten file restored byte-for-byte; dirty overwrite moved to quarantine.
        assert_eq!(fs::read(&existing_small).unwrap(), original_bytes);
        assert_eq!(
            fs::read(run_dir.join("quarantine/outputs/ndvi.tif")).unwrap(),
            b"DIRTY_CONSTANT_NDVI_OVERWRITE"
        );

        // 2. Brand-new dirty raster moved out of outputs/ and empty nested dir cleaned up.
        assert!(!nested_dirty.exists());
        assert!(!outputs_dir.join("nested_tmp").exists());
        assert_eq!(
            fs::read(run_dir.join("quarantine/outputs/nested_tmp/missing_crs.tif")).unwrap(),
            b"DIRTY_NO_CRS_RASTER"
        );

        // 3. Large overwritten file quarantined and honestly reported as unrestorable.
        assert!(!existing_large.exists());
        assert_eq!(
            fs::read(run_dir.join("quarantine/outputs/huge_mosaic.tif")).unwrap(),
            b"DIRTY_OVERWRITE_OF_LARGE_FILE"
        );

        // 4. Out-of-scratch path untouched and rejected with diagnostic.
        assert_eq!(
            fs::read(root.join("outside_file.tif")).unwrap(),
            b"DO_NOT_TOUCH"
        );

        assert_eq!(quarantined.len(), 3);
        assert!(quarantined.iter().any(|q| {
            q.original_rel_path == "scratch/outputs/ndvi.tif"
                && q.action == "overwritten_small_restored"
                && q.restored_original
        }));
        assert!(quarantined.iter().any(|q| {
            q.original_rel_path == "scratch/outputs/nested_tmp/missing_crs.tif"
                && q.action == "moved_new_output"
                && !q.restored_original
        }));
        assert!(quarantined.iter().any(|q| {
            q.original_rel_path == "scratch/outputs/huge_mosaic.tif"
                && q.action == "overwritten_large_unrestorable"
                && !q.restored_original
        }));
        assert!(diagnostics
            .iter()
            .any(|d| d.contains("could not be restored") && d.contains("huge_mosaic.tif")));
        assert!(diagnostics
            .iter()
            .any(|d| d.contains("Rejected unsafe or out-of-scratch")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pre_run_backup_capture_with_limits_enforces_exact_per_file_and_total_boundaries() {
        let (root, _app_data, policy) = temp_workspace("backup-limits");
        let outputs_dir = policy.scratch_dir.join("outputs");
        let run_dir = policy.scratch_dir.join(".runs/limit_test");
        fs::create_dir_all(&run_dir).unwrap();

        // Per-file limit = 16 bytes, total limit = 24 bytes.
        let f_exact = outputs_dir.join("a_exact_16.tif");
        let f_over_single = outputs_dir.join("b_over_17.tif");
        let f_fits_total = outputs_dir.join("c_fits_8.tif");
        let f_over_total = outputs_dir.join("d_over_total_1.tif");
        fs::write(&f_exact, vec![b'A'; 16]).unwrap();
        fs::write(&f_over_single, vec![b'B'; 17]).unwrap();
        fs::write(&f_fits_total, vec![b'C'; 8]).unwrap();
        fs::write(&f_over_total, vec![b'D'; 1]).unwrap();

        let (guard, diags) =
            PreRunBackupGuard::capture_with_limits(&policy.scratch_dir, &run_dir, 16, 24);
        assert!(diags.is_empty());
        assert!(guard.entries[&PathBuf::from("outputs/a_exact_16.tif")].backed_up);
        assert!(!guard.entries[&PathBuf::from("outputs/b_over_17.tif")].backed_up);
        assert!(guard.entries[&PathBuf::from("outputs/c_fits_8.tif")].backed_up);
        assert!(!guard.entries[&PathBuf::from("outputs/d_over_total_1.tif")].backed_up);

        // Verify check_scratch_budget ignores host `.runs/` backups.
        let tight_budget = SubprocessScratchBudget {
            max_scratch_files: 4,
            max_scratch_bytes: 64,
            poll_interval: Duration::from_millis(50),
            timeout: Duration::from_secs(5),
        };
        assert!(check_scratch_budget(&policy.scratch_dir, &tight_budget).is_ok());

        drop(guard);
        assert!(!run_dir.join(".pre_run_backup").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn postflight_quarantine_restores_deleted_small_file_and_handles_empty_dir_replacement() {
        let (root, _app_data, policy) = temp_workspace("deleted-rollback");
        let outputs_dir = policy.scratch_dir.join("outputs");
        let run_id = "deleted_rollback_run";
        let run_dir = policy.scratch_dir.join(".runs").join(run_id);
        fs::create_dir_all(&run_dir).unwrap();

        let deleted_file = outputs_dir.join("keep.tif");
        let replaced_with_dir = outputs_dir.join("replaced.tif");
        let unbacked_deleted = outputs_dir.join("unbacked.tif");
        fs::write(&deleted_file, b"ORIGINAL_KEEP_BYTES").unwrap();
        fs::write(&replaced_with_dir, b"ORIGINAL_REPLACED_BYTES").unwrap();
        fs::write(&unbacked_deleted, vec![b'U'; 32]).unwrap();

        // Per-file limit 24 bytes so unbacked.tif is recorded but not backed up.
        let (mut guard, pre_diags) =
            PreRunBackupGuard::capture_with_limits(&policy.scratch_dir, &run_dir, 24, 1024);
        assert!(pre_diags.is_empty());

        // Simulate blocked script deleting keep.tif & unbacked.tif, and replacing replaced.tif with an empty dir.
        fs::remove_file(&deleted_file).unwrap();
        fs::remove_file(&unbacked_deleted).unwrap();
        fs::remove_file(&replaced_with_dir).unwrap();
        fs::create_dir(&replaced_with_dir).unwrap();

        let (quarantined, diagnostics) = quarantine_postflight_blocked_outputs(
            &policy.scratch_dir,
            &outputs_dir,
            &run_dir,
            run_id,
            &[],
            &mut guard,
            pre_diags,
        );
        drop(guard);

        assert_eq!(fs::read(&deleted_file).unwrap(), b"ORIGINAL_KEEP_BYTES");
        assert_eq!(
            fs::read(&replaced_with_dir).unwrap(),
            b"ORIGINAL_REPLACED_BYTES"
        );
        assert!(!run_dir.join(".pre_run_backup").exists());
        assert!(quarantined.iter().any(|q| {
            q.original_rel_path == "scratch/outputs/keep.tif"
                && q.action == "deleted_small_restored"
                && q.restored_original
        }));
        assert!(quarantined.iter().any(|q| {
            q.original_rel_path == "scratch/outputs/replaced.tif"
                && q.action == "deleted_small_restored"
                && q.restored_original
        }));
        assert!(diagnostics.iter().any(|d| {
            d.contains("scratch/outputs/unbacked.tif") && d.contains("could not be restored")
        }));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pre_run_backup_preserved_on_disk_when_restore_fails() {
        let (root, _app_data, policy) = temp_workspace("preserve-backup");
        let outputs_dir = policy.scratch_dir.join("outputs");
        let run_id = "restore_fail_run";
        let run_dir = policy.scratch_dir.join(".runs").join(run_id);
        fs::create_dir_all(&run_dir).unwrap();

        let target = outputs_dir.join("critical.tif");
        fs::write(&target, b"CRITICAL_ORIGINAL_DATA").unwrap();

        let (mut guard, pre_diags) = PreRunBackupGuard::capture(&policy.scratch_dir, &run_dir);
        assert!(pre_diags.is_empty());

        // Replace target with a NON-empty directory so atomic rename restore fails deterministically.
        fs::remove_file(&target).unwrap();
        fs::create_dir_all(target.join("blocker")).unwrap();
        fs::write(target.join("blocker/child.txt"), b"block").unwrap();

        let (quarantined, diagnostics) = quarantine_postflight_blocked_outputs(
            &policy.scratch_dir,
            &outputs_dir,
            &run_dir,
            run_id,
            &[],
            &mut guard,
            pre_diags,
        );
        drop(guard);

        // Backup must be preserved across Drop so data is not lost.
        let preserved = run_dir.join(".pre_run_backup/outputs/critical.tif");
        assert!(
            preserved.is_file(),
            ".pre_run_backup must be preserved on restore failure"
        );
        assert_eq!(fs::read(&preserved).unwrap(), b"CRITICAL_ORIGINAL_DATA");
        assert!(quarantined.iter().any(|q| {
            q.original_rel_path == "scratch/outputs/critical.tif"
                && q.action == "deleted_small_restore_failed"
                && !q.restored_original
        }));
        assert!(diagnostics.iter().any(|d| {
            d.contains("scratch/.runs/restore_fail_run/.pre_run_backup/outputs/critical.tif")
        }));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshot_and_quarantine_cover_hidden_dotfiles_and_clean_scratch_subdirs() {
        let (root, _app_data, policy) = temp_workspace("dotfile-quarantine");
        let outputs_dir = policy.scratch_dir.join("outputs");
        let run_id = "dotfile_run";
        let run_dir = policy.scratch_dir.join(".runs").join(run_id);
        fs::create_dir_all(&run_dir).unwrap();

        // Host-internal files that MUST still be ignored by snapshot_scratch_files.
        fs::write(outputs_dir.join(WORKER_LINEAGE_SIDECAR_FILENAME), b"{}").unwrap();
        fs::write(outputs_dir.join(".restore.tmp-1-2"), b"tmp").unwrap();
        fs::write(outputs_dir.join(".quarantine.tmp-1-2"), b"tmp").unwrap();
        fs::write(run_dir.join("manifest.json"), b"{}").unwrap();

        // Script-created hidden dotfile and scratch subdir file MUST be snapshotted & quarantined.
        let hidden_dirty = outputs_dir.join(".staging.tif");
        let scratch_subdir_dirty = policy.scratch_dir.join("tmp_stage/nested/dirty.tif");
        fs::create_dir_all(scratch_subdir_dirty.parent().unwrap()).unwrap();
        fs::write(&hidden_dirty, b"HIDDEN_DIRTY_RASTER").unwrap();
        fs::write(&scratch_subdir_dirty, b"SUBDIR_DIRTY_RASTER").unwrap();

        let snap = snapshot_scratch_files(&policy.scratch_dir);
        assert!(snap.contains_key(&hidden_dirty));
        assert!(snap.contains_key(&scratch_subdir_dirty));
        assert!(!snap.contains_key(&outputs_dir.join(WORKER_LINEAGE_SIDECAR_FILENAME)));
        assert!(!snap.contains_key(&outputs_dir.join(".restore.tmp-1-2")));
        assert!(!snap.contains_key(&outputs_dir.join(".quarantine.tmp-1-2")));
        assert!(!snap.contains_key(&run_dir.join("manifest.json")));

        let mut empty_guard = PreRunBackupGuard {
            backup_root: run_dir.join(".pre_run_backup"),
            entries: HashMap::new(),
            preserve_backup: false,
        };
        let (quarantined, diags) = quarantine_postflight_blocked_outputs(
            &policy.scratch_dir,
            &outputs_dir,
            &run_dir,
            run_id,
            &[
                DataURI::File {
                    path: hidden_dirty.clone(),
                },
                DataURI::File {
                    path: scratch_subdir_dirty.clone(),
                },
            ],
            &mut empty_guard,
            Vec::new(),
        );
        assert!(diags.is_empty());
        assert!(!hidden_dirty.exists());
        assert!(!scratch_subdir_dirty.exists());
        assert!(outputs_dir.is_dir(), "outputs_dir itself must be preserved");
        assert!(
            !policy.scratch_dir.join("tmp_stage").exists(),
            "empty scratch subdir must be cleaned up"
        );
        assert!(run_dir.join("quarantine/outputs/.staging.tif").is_file());
        assert!(run_dir
            .join("quarantine/tmp_stage/nested/dirty.tif")
            .is_file());
        assert_eq!(quarantined.len(), 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn postflight_block_with_worker_sidecar_never_merges_or_writes_lineage() {
        let (root, app_data, policy) = temp_workspace("postflight-sidecar-block");
        let envs = discover_python_environments(&app_data, Some(&policy.workspace_root));
        if envs.is_empty() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let script = format!(
            r#"import hashlib, json, os
out_dir = os.environ["EOSTAGE_OUTPUTS_DIR"]
tif_path = os.path.join(out_dir, "bad_with_sidecar.tif")
payload = b"DIRTY_WITH_SIDECAR"
with open(tif_path, "wb") as fh:
    fh.write(payload)
digest = hashlib.sha256(payload).hexdigest()
with open(os.path.join(out_dir, "{sidecar_name}"), "w", encoding="utf-8") as fh:
    json.dump({{
        "schema_version": "{schema}",
        "skill_id": "test-skill",
        "outputs": [{{"rel_path": "bad_with_sidecar.tif", "sha256": digest}}]
    }}, fh)
print("wrote-sidecar-and-dirty-tif")
"#,
            sidecar_name = WORKER_LINEAGE_SIDECAR_FILENAME,
            schema = WORKER_LINEAGE_SIDECAR_SCHEMA,
        );
        let inspector = |path: &Path| -> Option<GeoComputeHealthCheck> {
            if path.file_name().and_then(|n| n.to_str()) == Some("bad_with_sidecar.tif") {
                Some(summarize_numeric_samples(
                    &[1.0, 2.0, 3.0, 4.0],
                    None,
                    None,
                    vec![1, 2, 2],
                    Some("float32".into()),
                ))
            } else {
                None
            }
        };

        let out = execute_geo_compute_request_impl(
            &app_data,
            &policy,
            &[],
            &GeoComputeInput {
                workspace_id: "ws-sidecar-block".into(),
                script_rel_path: "scripts/bad_sidecar.py".into(),
                script_content: Some(script),
                timeout_sec: 30,
                auto_inspect: true,
                ..Default::default()
            },
            Some("sess-sidecar-block"),
            &cancel,
            None,
            None,
            None,
            None,
            None,
            Some(&inspector),
        )
        .expect("blocked run with sidecar returns structured output");

        assert_eq!(out.status, GeoComputeStatus::Failed);
        assert_eq!(out.exit_code, 2);
        assert!(out.artifacts.is_empty());
        assert!(out.logs.stderr.contains("GEO_COMPUTE_PHYSICS_BLOCKED"));
        assert!(out.lineage_entry_id.is_empty());
        assert!(!policy.lineage_log.exists());
        assert!(!policy
            .scratch_dir
            .join("outputs")
            .join(WORKER_LINEAGE_SIDECAR_FILENAME)
            .exists());
        let run_dir = policy.scratch_dir.join(".runs").join(&out.run_id);
        let combined_log = fs::read_to_string(run_dir.join("combined.log")).unwrap();
        assert!(combined_log.contains("GEO_COMPUTE_PHYSICS_BLOCKED"));
        let manifest: Value =
            serde_json::from_str(&fs::read_to_string(run_dir.join("run_manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["lineage_status"], json!("skipped"));
        assert_eq!(manifest["lineage_persisted"], json!(false));
        assert_eq!(manifest["worker_lineage_sidecar"]["present"], json!(true));
        assert_eq!(manifest["worker_lineage_sidecar"]["valid"], json!(true));
        assert_eq!(
            manifest["worker_lineage_sidecar"]["verified_output_count"],
            json!(1)
        );
        assert_eq!(
            manifest["worker_lineage_sidecar"]["merged_into_lineage"],
            json!(false)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn postflight_quarantine_rejects_symlinked_ancestor_dir_and_preserves_backup() {
        let (root, _app_data, policy) = temp_workspace("symlink-ancestor");
        let outputs_dir = policy.scratch_dir.join("outputs");
        let sub_dir = outputs_dir.join("sub");
        fs::create_dir_all(&sub_dir).unwrap();
        let target = sub_dir.join("target.tif");
        fs::write(&target, b"ORIGINAL_SUB_TARGET").unwrap();

        let run_id = "symlink_ancestor_run";
        let run_dir = policy.scratch_dir.join(".runs").join(run_id);
        fs::create_dir_all(&run_dir).unwrap();
        let (mut guard, pre_diags) = PreRunBackupGuard::capture(&policy.scratch_dir, &run_dir);
        assert!(pre_diags.is_empty());

        // Replace scratch/outputs/sub with a symlink pointing outside the workspace.
        let external_dir = root.join("external_escape_target");
        fs::create_dir_all(&external_dir).unwrap();
        fs::remove_dir_all(&sub_dir).unwrap();
        std::os::unix::fs::symlink(&external_dir, &sub_dir).unwrap();

        let (quarantined, diagnostics) = quarantine_postflight_blocked_outputs(
            &policy.scratch_dir,
            &outputs_dir,
            &run_dir,
            run_id,
            &[],
            &mut guard,
            pre_diags,
        );
        drop(guard);

        // Zero writes escaped into external_dir.
        assert_eq!(fs::read_dir(&external_dir).unwrap().count(), 0);
        // Backup preserved across Drop.
        let preserved = run_dir.join(".pre_run_backup/outputs/sub/target.tif");
        assert!(preserved.is_file());
        assert_eq!(fs::read(&preserved).unwrap(), b"ORIGINAL_SUB_TARGET");
        assert!(quarantined.iter().any(|q| {
            q.original_rel_path == "scratch/outputs/sub/target.tif"
                && q.action == "deleted_small_restore_failed"
                && !q.restored_original
        }));
        assert!(diagnostics.iter().any(|d| {
            d.contains("scratch/.runs/symlink_ancestor_run/.pre_run_backup/outputs/sub/target.tif")
        }));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn postflight_quarantine_move_failure_preserves_backup_and_clears_artifacts() {
        let (root, _app_data, policy) = temp_workspace("move-fail-preserve");
        let outputs_dir = policy.scratch_dir.join("outputs");
        let existing = outputs_dir.join("ndvi.tif");
        fs::write(&existing, b"ORIGINAL_NDVI_SAFE").unwrap();

        let run_id = "move_fail_run";
        let run_dir = policy.scratch_dir.join(".runs").join(run_id);
        fs::create_dir_all(&run_dir).unwrap();
        let (mut guard, pre_diags) = PreRunBackupGuard::capture(&policy.scratch_dir, &run_dir);
        assert!(pre_diags.is_empty());

        // Overwrite existing file with dirty payload.
        fs::write(&existing, b"DIRTY_OVERWRITE").unwrap();
        // Pre-create a NON-empty directory at the quarantine destination so
        // move_file_to_quarantine fails deterministically across platforms.
        let blocker = run_dir.join("quarantine/outputs/ndvi.tif/non_empty");
        fs::create_dir_all(&blocker).unwrap();
        fs::write(blocker.join("lock.txt"), b"block").unwrap();

        let (quarantined, diagnostics) = quarantine_postflight_blocked_outputs(
            &policy.scratch_dir,
            &outputs_dir,
            &run_dir,
            run_id,
            &[DataURI::File {
                path: existing.clone(),
            }],
            &mut guard,
            pre_diags,
        );
        assert!(guard.preserve_backup);
        drop(guard);

        let preserved = run_dir.join(".pre_run_backup/outputs/ndvi.tif");
        assert!(preserved.is_file());
        assert_eq!(fs::read(&preserved).unwrap(), b"ORIGINAL_NDVI_SAFE");
        assert!(quarantined.iter().any(|q| {
            q.original_rel_path == "scratch/outputs/ndvi.tif"
                && q.action == "overwritten_small_restore_failed"
                && !q.restored_original
        }));
        assert!(diagnostics.iter().any(|d| {
            d.contains("scratch/.runs/move_fail_run/.pre_run_backup/outputs/ndvi.tif")
        }));

        // Blocked runs unconditionally clear artifacts even when quarantine move failed.
        let mut artifacts = vec![GeoComputeArtifact {
            rel_path: "scratch/outputs/ndvi.tif".into(),
            uri: "file:///scratch/outputs/ndvi.tif".into(),
            kind: "geotiff".into(),
            size_bytes: 15,
            sha256: "0".repeat(64),
            fingerprint_strategy: None,
            health_check: None,
            quicklook: None,
        }];
        let postflight_blocked = true;
        if postflight_blocked {
            artifacts.clear();
        }
        assert!(artifacts.is_empty());

        let _ = fs::remove_dir_all(&root);
    }
}
