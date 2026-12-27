//! Optional Conda `burst2safe` bridge for lossless local burst reconstruction.
//!
//! This module owns request admission and the post-export pure-Rust SAFE
//! preflight gate.  The embedded Python worker only performs the upstream
//! Python API call with `keep_files=True` and leaves products in private
//! staging; no staged product is promoted before every SAFE passes preflight.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use insar_core::storage_guard::DiskLowPolicy;
use insar_download::disk_guard::{default_free_space_probe, disk_low_reason};
use insar_gis::process_tree::{
    run_command_in_process_tree, ProcessTreeController, ProcessTreeOutcome,
};
use insar_gis::safe_preflight::{self, SafePreflightMode, SafePreflightReport};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ShellError;
use crate::external_gis_bridge::{
    apply_sanitized_subprocess_env, discover_conda_environments, load_external_gis_prefs,
    prepend_conda_env_path, resolve_conda_env_python,
};

const WORKER_PY: &str = include_str!("insar_burst_safe_worker.py");
const WORKER_CACHE_DIR: &str = "insar_runtime";
const MIN_FREE_DISK_MIB: u64 = 512;
const DEFAULT_RUN_TIMEOUT_SECS: u64 = 1800;
const MAX_RUN_TIMEOUT_SECS: u64 = 7200;
const PROBE_TIMEOUT_SECS: u64 = 120;
const INSTALL_HINT: &str = "conda install -c conda-forge burst2safe";
const RUNTIME_MISSING_MESSAGE: &str = "未发现可用的 burst2safe；请运行 conda install -c conda-forge burst2safe，或使用 ASF HyP3 云端 burst-to-SAFE 流程。EOStage 不内置 Python 运行时。";
static FILE_NONCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BurstSafeProbeRequest {
    #[serde(default)]
    pub burst_input_dir: Option<String>,
    #[serde(default)]
    pub conda_env_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BurstSafeProbeResponse {
    pub conda_env_path: Option<String>,
    pub python_executable: Option<String>,
    pub burst2safe_available: bool,
    pub burst2safe_version: Option<String>,
    pub gdal_available: bool,
    pub tifffile_available: bool,
    pub valid_burst_pairs: usize,
    pub incomplete_burst_dirs: usize,
    pub install_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BurstSafeExportRequest {
    pub burst_input_dir: String,
    pub output_dir: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
    #[serde(default)]
    pub all_anns: Option<bool>,
    #[serde(default)]
    pub run_key: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BurstSafeExportResponse {
    pub safe_dir: String,
    pub safe_dirs: Vec<String>,
    pub source_files_preserved: bool,
    pub preflight: SafePreflightReport,
    pub preflights: Vec<SafePreflightReport>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafePreflightRequest {
    pub safe_dir: String,
    pub mode: SafePreflightMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorkerProbePayload {
    #[serde(default)]
    burst2safe_available: bool,
    #[serde(default)]
    burst2safe_version: Option<String>,
    #[serde(default)]
    gdal_available: bool,
    #[serde(default)]
    tifffile_available: bool,
    #[serde(default)]
    valid_burst_pairs: usize,
    #[serde(default)]
    incomplete_burst_dirs: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorkerExportPayload {
    safe_dirs: Vec<String>,
    source_files_preserved: bool,
    staging_dir: String,
}

/// Registry of active optional-worker process trees, keyed by caller run key.
#[derive(Clone, Default)]
pub struct InsarBurstSafeRuntimeState {
    active_runs: Arc<Mutex<HashMap<String, Arc<ProcessTreeController>>>>,
}

impl InsarBurstSafeRuntimeState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel_run(&self, run_key: &str) -> bool {
        let key = normalize_run_key(run_key);
        let controller = self
            .active_runs
            .lock()
            .ok()
            .and_then(|runs| runs.get(&key).cloned());
        if let Some(controller) = controller {
            controller.terminate_now();
            true
        } else {
            false
        }
    }

    pub fn cancel_all_runs(&self) {
        let controllers: Vec<Arc<ProcessTreeController>> = self
            .active_runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect();
        for controller in controllers {
            controller.terminate_now();
        }
    }

    fn register_run(
        &self,
        key: &str,
        controller: Arc<ProcessTreeController>,
    ) -> Result<(), ShellError> {
        let mut runs = self
            .active_runs
            .lock()
            .map_err(|_| burst_err("BURST_RUNTIME_LOCK_POISONED", "burst2safe 运行状态锁异常"))?;
        if runs.contains_key(key) {
            return Err(burst_err(
                "BURST_RUN_ALREADY_ACTIVE",
                "当前 run_key 已有正在执行的 burst-to-SAFE 任务。",
            ));
        }
        runs.insert(key.to_owned(), controller);
        Ok(())
    }

    fn unregister_run(&self, key: &str) {
        if let Ok(mut runs) = self.active_runs.lock() {
            runs.remove(key);
        }
    }
}

fn burst_err(code: &'static str, message: &str) -> ShellError {
    ShellError {
        code: code.to_owned(),
        message_key: "insar.burst_safe.error".to_owned(),
        context: Some(message.to_owned()),
        diagnostic: None,
        diagnostic_context: None,
        update_error: None,
    }
}

fn burst_err_context(code: &'static str, message: &str, context: String) -> ShellError {
    ShellError {
        code: code.to_owned(),
        message_key: "insar.burst_safe.error".to_owned(),
        context: Some(format!("{message}: {context}")),
        diagnostic: None,
        diagnostic_context: None,
        update_error: None,
    }
}

fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        text.into_owned()
    }
}

fn normalize_run_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "burst-safe-default".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn new_run_key() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("burst-safe-{}-{nanos}", std::process::id())
}

fn absolute_path(raw: &str, label: &str) -> Result<PathBuf, ShellError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(burst_err(
            "BURST_INVALID_PATH",
            &format!("{label}不能为空或包含空字符"),
        ));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(burst_err(
            "BURST_INVALID_PATH",
            &format!("{label}必须是不含 '..' 的绝对路径: {trimmed}"),
        ));
    }
    Ok(path)
}

fn validate_input_dir(raw: &str) -> Result<PathBuf, ShellError> {
    let path = absolute_path(raw, "burst_input_dir")?;
    let metadata = fs::metadata(&path).map_err(|error| {
        burst_err(
            "BURST_INPUT_DIR_INVALID",
            &format!("burst 输入目录不可访问: {error}"),
        )
    })?;
    if !metadata.is_dir() {
        return Err(burst_err(
            "BURST_INPUT_DIR_INVALID",
            "burst_input_dir 不是目录",
        ));
    }
    fs::canonicalize(&path).map_err(|error| {
        burst_err(
            "BURST_INPUT_DIR_INVALID",
            &format!("无法规范化 burst 输入目录: {error}"),
        )
    })
}

#[derive(Debug, Default)]
struct BurstScan {
    valid_pairs: usize,
    incomplete_dirs: usize,
}

fn scan_burst_pairs(input_dir: &Path, reject_incomplete: bool) -> Result<BurstScan, ShellError> {
    let mut pairs: BTreeMap<(PathBuf, String), (bool, bool)> = BTreeMap::new();
    let mut duplicate_stems: std::collections::BTreeSet<(PathBuf, String)> =
        std::collections::BTreeSet::new();
    let mut pending = vec![input_dir.to_path_buf()];
    let mut visited = 0usize;
    while let Some(dir) = pending.pop() {
        visited += 1;
        if visited > 100_000 {
            return Err(burst_err(
                "BURST_ASSET_LIMIT_EXCEEDED",
                "burst 目录数量超过安全上限",
            ));
        }
        let entries = fs::read_dir(&dir).map_err(|error| {
            burst_err(
                "BURST_INPUT_DIR_INVALID",
                &format!("读取 burst 目录失败 ({}): {error}", dir.display()),
            )
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                burst_err(
                    "BURST_INPUT_DIR_INVALID",
                    &format!("读取 burst 文件失败: {error}"),
                )
            })?;
            let file_type = entry.file_type().map_err(|error| {
                burst_err(
                    "BURST_INPUT_DIR_INVALID",
                    &format!("读取 burst 文件类型失败: {error}"),
                )
            })?;
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                pending.push(path);
            } else if file_type.is_file() {
                match path
                    .extension()
                    .and_then(|value| value.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref()
                {
                    Some("tiff") | Some("xml") => {
                        let suffix = path
                            .extension()
                            .and_then(|value| value.to_str())
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        let stem = path
                            .file_stem()
                            .and_then(|value| value.to_str())
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        let key = (dir.clone(), stem);
                        let pair = pairs.entry(key.clone()).or_default();
                        if suffix == "tiff" {
                            if pair.0 {
                                duplicate_stems.insert(key);
                            }
                            pair.0 = true;
                        } else {
                            if pair.1 {
                                duplicate_stems.insert(key);
                            }
                            pair.1 = true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let mut scan = BurstScan::default();
    for (key, (has_tiff, has_xml)) in pairs {
        if has_tiff && has_xml && !duplicate_stems.contains(&key) {
            scan.valid_pairs += 1;
        } else {
            scan.incomplete_dirs += 1;
        }
    }
    if reject_incomplete && scan.incomplete_dirs > 0 {
        return Err(burst_err(
            "BURST_ASSET_PAIR_INCOMPLETE",
            &format!(
                "发现 {} 个 burst 文件 stem 缺少配对或存在重复扩展名，拒绝导出。",
                scan.incomplete_dirs
            ),
        ));
    }
    if reject_incomplete && scan.valid_pairs == 0 {
        return Err(burst_err(
            "BURST_ASSET_PAIR_MISSING",
            "未发现完整 .tiff + .xml burst 文件对。",
        ));
    }
    Ok(scan)
}

fn check_free_disk_space(target: &Path) -> Result<(), ShellError> {
    let policy = DiskLowPolicy {
        floor_bytes: MIN_FREE_DISK_MIB * 1024 * 1024,
        floor_percent_of_total: 0,
        floor_percent_cap_bytes: 0,
        file_headroom_bytes: 0,
    };
    if let Some(reason) =
        disk_low_reason(default_free_space_probe().as_ref(), &policy, target, None)
    {
        return Err(burst_err(
            "BURST_DISK_LOW",
            &format!("输出磁盘可用空间不足（最低需 {MIN_FREE_DISK_MIB} MiB）: {reason:?}"),
        ));
    }
    Ok(())
}

fn validate_output_parent(raw: &str, input_dir: &Path) -> Result<PathBuf, ShellError> {
    let output = absolute_path(raw, "output_dir")?;
    let resolved_output = match fs::symlink_metadata(&output) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(burst_err(
                    "BURST_OUTPUT_DIR_INVALID",
                    "output_dir 不能是符号链接、文件或其他非目录项。",
                ));
            }
            fs::canonicalize(&output).map_err(|error| {
                burst_err(
                    "BURST_OUTPUT_DIR_INVALID",
                    &format!("无法规范化输出目录: {error}"),
                )
            })?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = output
                .parent()
                .ok_or_else(|| burst_err("BURST_OUTPUT_DIR_INVALID", "输出路径缺少父目录"))?;
            if !parent.is_dir() {
                return Err(burst_err(
                    "BURST_OUTPUT_DIR_INVALID",
                    "输出目录的父目录不存在或不是目录。",
                ));
            }
            let canonical_parent = fs::canonicalize(parent).map_err(|error| {
                burst_err(
                    "BURST_OUTPUT_DIR_INVALID",
                    &format!("无法规范化输出目录父路径: {error}"),
                )
            })?;
            let name = output
                .file_name()
                .ok_or_else(|| burst_err("BURST_OUTPUT_DIR_INVALID", "输出路径缺少目录名"))?;
            canonical_parent.join(name)
        }
        Err(error) => {
            return Err(burst_err(
                "BURST_OUTPUT_DIR_INVALID",
                &format!("无法检查输出目录: {error}"),
            ))
        }
    };
    if resolved_output == input_dir
        || input_dir.starts_with(&resolved_output)
        || resolved_output.starts_with(input_dir)
    {
        return Err(burst_err(
            "BURST_OUTPUT_DIR_INVALID",
            "输出目录不能与 burst 输入目录相同或互相包含。",
        ));
    }
    if resolved_output.exists() {
        let entries = fs::read_dir(&resolved_output).map_err(|error| {
            burst_err(
                "BURST_OUTPUT_DIR_INVALID",
                &format!("无法读取输出目录: {error}"),
            )
        })?;
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .to_ascii_uppercase()
                .ends_with(".SAFE")
            {
                return Err(burst_err(
                    "BURST_SAFE_DESTINATION_EXISTS",
                    "输出目录已有 .SAFE 产品，拒绝覆盖。",
                ));
            }
        }
    }
    check_free_disk_space(if resolved_output.exists() {
        &resolved_output
    } else {
        resolved_output.parent().unwrap_or(&resolved_output)
    })?;
    Ok(resolved_output)
}

fn has_burst2safe_files(prefix: &Path) -> bool {
    if let Ok(entries) = fs::read_dir(prefix.join("conda-meta")) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with("burst2safe-")
                && entry
                    .file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with(".json")
            {
                return true;
            }
        }
    }
    #[cfg(not(windows))]
    let mut site_dirs = Vec::new();
    #[cfg(not(windows))]
    for lib_name in ["lib", "lib64"] {
        if let Ok(entries) = fs::read_dir(prefix.join(lib_name)) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with("python") {
                    site_dirs.push(entry.path().join("site-packages"));
                }
            }
        }
    }
    #[cfg(windows)]
    let site_dirs = [prefix.join("Lib").join("site-packages")];
    site_dirs.iter().any(|site| {
        fs::read_dir(site)
            .map(|entries| {
                entries.flatten().any(|entry| {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    name == "burst2safe"
                        || name.starts_with("burst2safe-")
                        || name.starts_with("burst2safe.")
                })
            })
            .unwrap_or(false)
    })
}

fn burst2safe_version_hint(prefix: &Path) -> Option<String> {
    let entries = fs::read_dir(prefix.join("conda-meta")).ok()?;
    entries.flatten().find_map(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("burst2safe-") && lower.ends_with(".json") {
            Some(name["burst2safe-".len()..name.len() - ".json".len()].to_owned())
        } else {
            None
        }
    })
}

type ResolvedRuntime = (PathBuf, PathBuf);

fn resolve_runtime(
    app_data_dir: &Path,
    explicit: Option<&str>,
    verify_installed: bool,
) -> Result<Option<ResolvedRuntime>, ShellError> {
    if let Some(raw) = explicit.map(str::trim).filter(|value| !value.is_empty()) {
        let (prefix, python) = resolve_conda_env_python(Path::new(raw)).map_err(|error| {
            burst_err_context(
                "BURST_CONDA_ENV_INVALID",
                "指定的 Conda/Python 环境不可用。",
                error,
            )
        })?;
        if verify_installed && !has_burst2safe_files(&prefix) {
            return Ok(None);
        }
        return Ok(Some((prefix, python)));
    }
    let prefs = load_external_gis_prefs(app_data_dir)
        .map_err(|error| burst_err("BURST_RUNTIME_PREFS_ERROR", &error))?;
    let environments = discover_conda_environments(&prefs, app_data_dir, false);
    let preferred = prefs.preferred_conda_env.as_deref();
    let mut candidates: Vec<_> = environments.into_iter().collect();
    candidates.sort_by_key(|env| {
        if preferred == Some(env.id.as_str())
            || preferred == Some(env.name.as_str())
            || preferred == Some(env.env_prefix.as_str())
        {
            0
        } else if env.name.to_ascii_lowercase().contains("burst2safe") {
            1
        } else {
            2
        }
    });
    for env in candidates {
        let prefix = PathBuf::from(&env.env_prefix);
        if has_burst2safe_files(&prefix) {
            return Ok(Some((prefix, PathBuf::from(&env.python_path))));
        }
    }
    Ok(None)
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(result, "{byte:02x}");
    }
    result
}

fn next_file_nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        ^ u128::from(FILE_NONCE.fetch_add(1, Ordering::Relaxed))
}

fn is_regular_nonsymlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
        .unwrap_or(false)
}

fn write_new_file(path: &Path, payload: &[u8]) -> Result<(), ShellError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            burst_err(
                "BURST_IO_ERROR",
                &format!("独占创建文件失败 ({}): {error}", path.display()),
            )
        })?;
    if let Err(error) = file.write_all(payload).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(burst_err(
            "BURST_IO_ERROR",
            &format!("写入文件失败 ({}): {error}", path.display()),
        ));
    }
    Ok(())
}

struct TemporaryFileGuard(PathBuf);

impl Drop for TemporaryFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct JobFileGuard(PathBuf);

impl Drop for JobFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn worker_cache_matches(target: &Path, digest: &str) -> bool {
    if !is_regular_nonsymlink(target) {
        return false;
    }
    fs::read(target)
        .map(|bytes| bytes_to_hex(&Sha256::digest(&bytes)) == digest)
        .unwrap_or(false)
}

fn materialize_worker_script(app_data_dir: &Path) -> Result<PathBuf, ShellError> {
    let digest = bytes_to_hex(&Sha256::digest(WORKER_PY.as_bytes()));
    let target = app_data_dir
        .join(WORKER_CACHE_DIR)
        .join(format!("insar_burst_safe_worker.{digest}.py"));
    if worker_cache_matches(&target, &digest) {
        return Ok(target);
    }
    if fs::symlink_metadata(&target).is_ok() {
        return Err(burst_err(
            "BURST_IO_ERROR",
            "worker 缓存已存在但不是匹配的常规文件。",
        ));
    }
    let parent = app_data_dir.join(WORKER_CACHE_DIR);
    fs::create_dir_all(&parent).map_err(|error| {
        burst_err(
            "BURST_IO_ERROR",
            &format!("创建 worker 缓存目录失败: {error}"),
        )
    })?;
    let temporary = parent.join(format!(
        ".insar_burst_safe_worker.{}.{}.tmp",
        std::process::id(),
        next_file_nonce()
    ));
    let guard = TemporaryFileGuard(temporary.clone());
    write_new_file(&temporary, WORKER_PY.as_bytes())?;
    match fs::rename(&temporary, &target) {
        Ok(()) => {}
        Err(_) if worker_cache_matches(&target, &digest) => {}
        Err(error) => {
            return Err(burst_err(
                "BURST_IO_ERROR",
                &format!("原子发布 worker 失败: {error}"),
            ))
        }
    }
    drop(guard);
    Ok(target)
}

fn write_job_json(app_data_dir: &Path, job: &serde_json::Value) -> Result<PathBuf, ShellError> {
    let directory = app_data_dir.join(WORKER_CACHE_DIR).join("jobs");
    fs::create_dir_all(&directory).map_err(|error| {
        burst_err(
            "BURST_IO_ERROR",
            &format!("创建 worker job 目录失败: {error}"),
        )
    })?;
    let target = directory.join(format!(
        "burst-safe-{}-{}.json",
        std::process::id(),
        next_file_nonce()
    ));
    let payload = serde_json::to_vec_pretty(job).map_err(|error| {
        burst_err(
            "BURST_SERDE_ERROR",
            &format!("序列化 worker job 失败: {error}"),
        )
    })?;
    write_new_file(&target, &payload)?;
    Ok(target)
}

fn configure_worker_command(
    cmd: &mut Command,
    python: &Path,
    prefix: &Path,
    script: &Path,
    job: &Path,
) {
    apply_sanitized_subprocess_env(cmd, Some(python));
    prepend_conda_env_path(cmd, prefix);
    cmd.env("PYTHONNOUSERSITE", "1");
    cmd.env("PYTHONUNBUFFERED", "1");
    cmd.arg("-I").arg(script).arg(job);
}

fn run_worker(
    app_data_dir: &Path,
    runtime: &ResolvedRuntime,
    job: &serde_json::Value,
    timeout: Duration,
    controller: &ProcessTreeController,
) -> Result<serde_json::Value, ShellError> {
    let (prefix, python) = runtime;
    let script = materialize_worker_script(app_data_dir)?;
    let job_path = write_job_json(app_data_dir, job)?;
    let _job_guard = JobFileGuard(job_path.clone());
    let mut command = Command::new(python);
    configure_worker_command(&mut command, python, prefix, &script, &job_path);
    let outcome: ProcessTreeOutcome =
        run_command_in_process_tree(&mut command, controller, timeout, None)
            .map_err(|error| burst_err("BURST2SAFE_SPAWN_FAILED", &error))?;
    parse_worker_outcome(&outcome)
}

fn parse_worker_outcome(outcome: &ProcessTreeOutcome) -> Result<serde_json::Value, ShellError> {
    if outcome.cancelled {
        return Err(burst_err(
            "BURST_EXPORT_CANCELLED",
            "burst-to-SAFE 导出已取消。",
        ));
    }
    if outcome.timed_out {
        return Err(burst_err(
            "BURST_EXPORT_TIMEOUT",
            "burst-to-SAFE 导出超时，已终止子进程树。",
        ));
    }
    let stdout = String::from_utf8_lossy(&outcome.stdout);
    let stderr = String::from_utf8_lossy(&outcome.stderr);
    let payload = stdout.lines().rev().find_map(|line| {
        line.strip_prefix("EOSTAGE_JSON:")
            .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
    });
    match payload {
        Some(value) if value.get("ok").and_then(|ok| ok.as_bool()) == Some(true) => Ok(value),
        Some(value) => {
            let error_code = value
                .get("error_code")
                .and_then(|code| code.as_str())
                .unwrap_or("BURST_WORKER_ERROR")
                .to_owned();
            let message = value
                .get("message")
                .and_then(|message| message.as_str())
                .unwrap_or("burst2safe worker 执行失败")
                .to_owned();
            let code: &'static str = match error_code.as_str() {
                "BURST_INPUT_DIR_INVALID" => "BURST_INPUT_DIR_INVALID",
                "BURST_OUTPUT_DIR_INVALID" => "BURST_OUTPUT_DIR_INVALID",
                "BURST_ASSET_PAIR_INCOMPLETE" => "BURST_ASSET_PAIR_INCOMPLETE",
                "BURST_ASSET_PAIR_MISSING" => "BURST_ASSET_PAIR_MISSING",
                "BURST_ASSET_DUPLICATE" => "BURST_ASSET_DUPLICATE",
                "BURST_ASSET_LIMIT_EXCEEDED" => "BURST_ASSET_LIMIT_EXCEEDED",
                "BURST_METADATA_INVALID" => "BURST_METADATA_INVALID",
                "BURST_SOURCE_FILE_CHANGED" => "BURST_SOURCE_FILE_CHANGED",
                "BURST_SAFE_DESTINATION_EXISTS" => "BURST_SAFE_DESTINATION_EXISTS",
                "BURST2SAFE_OUTPUT_INVALID" => "BURST2SAFE_OUTPUT_INVALID",
                "BURST_WORKER_USAGE" => "BURST_WORKER_USAGE",
                _ => "BURST_WORKER_ERROR",
            };
            if message.contains("No module named") && message.contains("burst2safe") {
                return Err(burst_err(
                    "BURST2SAFE_RUNTIME_MISSING",
                    RUNTIME_MISSING_MESSAGE,
                ));
            }
            Err(burst_err(code, &message))
        }
        _ => {
            let tail = stderr
                .lines()
                .rev()
                .take(8)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            Err(burst_err(
                "BURST_WORKER_CRASH",
                &format!(
                    "burst2safe worker 异常退出 (exit={:?}): {tail}",
                    outcome.status_code
                ),
            ))
        }
    }
}

pub fn probe_burst2safe_runtime(
    app_data_dir: &Path,
    req: &BurstSafeProbeRequest,
) -> Result<BurstSafeProbeResponse, ShellError> {
    let mut response = BurstSafeProbeResponse {
        install_hint: INSTALL_HINT.to_owned(),
        ..Default::default()
    };
    if let Some(raw) = req
        .burst_input_dir
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let input = validate_input_dir(raw)?;
        let scan = scan_burst_pairs(&input, false)?;
        response.valid_burst_pairs = scan.valid_pairs;
        response.incomplete_burst_dirs = scan.incomplete_dirs;
    }
    let Some(runtime) = resolve_runtime(app_data_dir, req.conda_env_path.as_deref(), false)? else {
        return Ok(response);
    };
    let (prefix, python) = runtime;
    response.conda_env_path = Some(display_path(&prefix));
    response.python_executable = Some(display_path(&python));
    response.burst2safe_version = burst2safe_version_hint(&prefix);
    let controller = ProcessTreeController::new();
    // Rust already reports non-throwing pair counts; the Python probe only
    // checks runtime imports and must not reject an incomplete selection.
    let job = serde_json::json!({ "mode": "probe" });
    let value = run_worker(
        app_data_dir,
        &(prefix, python),
        &job,
        Duration::from_secs(PROBE_TIMEOUT_SECS),
        &controller,
    )?;
    let payload: WorkerProbePayload = serde_json::from_value(value).map_err(|error| {
        burst_err(
            "BURST_WORKER_PROTOCOL_ERROR",
            &format!("worker probe 响应无效: {error}"),
        )
    })?;
    response.burst2safe_available = payload.burst2safe_available;
    response.gdal_available = payload.gdal_available;
    response.tifffile_available = payload.tifffile_available;
    if response.burst2safe_available && response.burst2safe_version.is_none() {
        response.burst2safe_version = payload.burst2safe_version;
    }
    Ok(response)
}

struct ActiveRunGuard<'a> {
    state: &'a InsarBurstSafeRuntimeState,
    key: String,
    controller: Arc<ProcessTreeController>,
}

impl Drop for ActiveRunGuard<'_> {
    fn drop(&mut self) {
        self.controller.terminate_now();
        self.state.unregister_run(&self.key);
    }
}

struct StagingCleanup(PathBuf);

impl Drop for StagingCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn export_local_bursts_to_safe(
    state: &InsarBurstSafeRuntimeState,
    app_data_dir: &Path,
    req: &BurstSafeExportRequest,
) -> Result<BurstSafeExportResponse, ShellError> {
    let started = Instant::now();
    // All admission checks precede output directories, worker materialization,
    // job files, state registration and subprocess creation.
    let input = validate_input_dir(&req.burst_input_dir)?;
    scan_burst_pairs(&input, true)?;
    let output = validate_output_parent(&req.output_dir, &input)?;
    let runtime = resolve_runtime(app_data_dir, req.conda_env_path.as_deref(), true)?
        .ok_or_else(|| burst_err("BURST2SAFE_RUNTIME_MISSING", RUNTIME_MISSING_MESSAGE))?;
    let run_key = req
        .run_key
        .as_deref()
        .map(normalize_run_key)
        .unwrap_or_else(new_run_key);
    let controller = Arc::new(ProcessTreeController::new());
    state.register_run(&run_key, Arc::clone(&controller))?;
    let _run_guard = ActiveRunGuard {
        state,
        key: run_key,
        controller: Arc::clone(&controller),
    };
    let result = export_admitted(app_data_dir, &runtime, req, &input, &output, &controller);
    result.map(|mut response| {
        response.elapsed_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        response
    })
}

fn build_export_job(
    input_dir: &Path,
    output_dir: &Path,
    staging_dir: &Path,
    all_anns: bool,
) -> serde_json::Value {
    serde_json::json!({
        "mode": "export",
        "burst_input_dir": display_path(input_dir),
        "output_dir": display_path(output_dir),
        "staging_dir": display_path(staging_dir),
        "all_anns": all_anns,
    })
}

fn export_admitted(
    app_data_dir: &Path,
    runtime: &ResolvedRuntime,
    req: &BurstSafeExportRequest,
    input_dir: &Path,
    output: &Path,
    controller: &ProcessTreeController,
) -> Result<BurstSafeExportResponse, ShellError> {
    let timeout = Duration::from_secs(
        req.timeout_secs
            .unwrap_or(DEFAULT_RUN_TIMEOUT_SECS)
            .clamp(60, MAX_RUN_TIMEOUT_SECS),
    );
    fs::create_dir_all(output).map_err(|error| {
        burst_err(
            "BURST_OUTPUT_DIR_INVALID",
            &format!("创建输出目录失败: {error}"),
        )
    })?;
    let staging_dir = output.join(format!(
        ".eostage-burst2safe-{}-{}",
        std::process::id(),
        next_file_nonce()
    ));
    fs::create_dir(&staging_dir).map_err(|error| {
        burst_err(
            "BURST_OUTPUT_DIR_INVALID",
            &format!("创建 staging 目录失败: {error}"),
        )
    })?;
    // Install cleanup before spawning so cancellation, timeout, crash and
    // malformed responses cannot strand partially reconstructed products.
    let cleanup = StagingCleanup(staging_dir.clone());
    let job = build_export_job(
        input_dir,
        output,
        &staging_dir,
        req.all_anns.unwrap_or(false),
    );
    let value = run_worker(app_data_dir, runtime, &job, timeout, controller)?;
    let payload: WorkerExportPayload = serde_json::from_value(value).map_err(|error| {
        burst_err(
            "BURST_WORKER_PROTOCOL_ERROR",
            &format!("worker export 响应无效: {error}"),
        )
    })?;
    if payload.safe_dirs.is_empty() || !payload.source_files_preserved {
        return Err(burst_err(
            "BURST_EXPORT_RESULT_INVALID",
            "worker 未报告完整 SAFE 产品或未通过源文件校验。",
        ));
    }
    let output_root = fs::canonicalize(output).unwrap_or_else(|_| output.to_path_buf());
    let staging_root = fs::canonicalize(PathBuf::from(&payload.staging_dir)).map_err(|error| {
        burst_err(
            "BURST_EXPORT_RESULT_INVALID",
            &format!("无法规范化 worker staging 路径: {error}"),
        )
    })?;
    let expected_staging = fs::canonicalize(&staging_dir).map_err(|error| {
        burst_err(
            "BURST_EXPORT_RESULT_INVALID",
            &format!("无法规范化宿主 staging 路径: {error}"),
        )
    })?;
    if staging_root != expected_staging
        || !staging_root.starts_with(&output_root)
        || !staging_root
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(".eostage-burst2safe-"))
    {
        return Err(burst_err(
            "BURST_EXPORT_RESULT_INVALID",
            "worker staging 目录不在输出目录内。",
        ));
    }
    let mut staged = Vec::new();
    let mut seen_names = std::collections::BTreeSet::new();
    for raw in &payload.safe_dirs {
        let path = fs::canonicalize(PathBuf::from(raw)).map_err(|error| {
            burst_err(
                "BURST_EXPORT_RESULT_INVALID",
                &format!("无法规范化 worker SAFE 路径: {error}"),
            )
        })?;
        if !path.starts_with(&staging_root)
            || path
                .extension()
                .and_then(|value| value.to_str())
                .is_none_or(|value| !value.eq_ignore_ascii_case("SAFE"))
            || !path.is_dir()
        {
            return Err(burst_err(
                "BURST_EXPORT_RESULT_INVALID",
                "worker 报告了 staging 之外的 SAFE 路径。",
            ));
        }
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| burst_err("BURST_EXPORT_RESULT_INVALID", "SAFE 文件名无效"))?;
        if !seen_names.insert(name.to_owned()) {
            return Err(burst_err(
                "BURST_EXPORT_RESULT_INVALID",
                "worker 报告重复 SAFE 产品名。",
            ));
        }
        if output.join(name).exists() {
            return Err(burst_err(
                "BURST_SAFE_DESTINATION_EXISTS",
                "目标 SAFE 已存在，拒绝覆盖。",
            ));
        }
        staged.push(path);
    }
    // Mandatory pure-Rust structural gate on EVERY product before ANY promotion.
    let mut preflights = Vec::with_capacity(staged.len());
    for path in &staged {
        let report =
            safe_preflight::validate_or_patch_safe_dir(path, SafePreflightMode::InspectAndPatch)
                .map_err(|error| {
                    burst_err_context(
                        "BURST_SAFE_PREFLIGHT_FAILED",
                        "SAFE 导出后结构预检失败。",
                        format!("{:?}: {error}", path),
                    )
                })?;
        if !report.overall_ok {
            let details = serde_json::to_string(&report)
                .unwrap_or_else(|_| "report serialization failed".to_owned());
            return Err(burst_err_context(
                "BURST_SAFE_PREFLIGHT_FAILED",
                "SAFE 未通过纯 Rust 预检，未发布到输出目录。",
                details,
            ));
        }
        preflights.push(report);
    }
    let mut promoted: Vec<PathBuf> = Vec::with_capacity(staged.len());
    for (path, report) in staged.into_iter().zip(preflights.iter_mut()) {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| burst_err("BURST_EXPORT_RESULT_INVALID", "SAFE 文件名无效"))?;
        let destination = output.join(name);
        // Staging is a direct child of output, so rename stays on one filesystem.
        if let Err(error) = fs::rename(&path, &destination) {
            let mut rollback_errors = Vec::new();
            for previous in promoted.iter().rev() {
                let previous_name = previous.file_name().unwrap_or_default();
                let restored = staging_root.join(previous_name);
                if let Err(rollback_error) = fs::rename(previous, &restored) {
                    if let Err(remove_error) = fs::remove_dir_all(previous) {
                        rollback_errors.push(format!(
                            "{}: {rollback_error}; {remove_error}",
                            previous.display()
                        ));
                    }
                }
            }
            let mut message = format!("原子发布 SAFE 失败 ({}): {error}", destination.display());
            if !rollback_errors.is_empty() {
                message.push_str("; 回滚失败: ");
                message.push_str(&rollback_errors.join(" | "));
            }
            return Err(burst_err("BURST_SAFE_PUBLISH_FAILED", &message));
        }
        report.safe_dir = display_path(&destination);
        promoted.push(destination);
    }
    drop(cleanup);
    let safe_dirs = promoted
        .iter()
        .map(|path| display_path(path))
        .collect::<Vec<_>>();
    let first = preflights
        .first()
        .cloned()
        .ok_or_else(|| burst_err("BURST_EXPORT_RESULT_INVALID", "缺少 SAFE preflight 报告"))?;
    Ok(BurstSafeExportResponse {
        safe_dir: safe_dirs.first().cloned().unwrap_or_default(),
        safe_dirs,
        source_files_preserved: payload.source_files_preserved,
        preflight: first,
        preflights,
        elapsed_ms: 0,
    })
}

pub fn validate_safe_directory(
    req: &SafePreflightRequest,
) -> Result<SafePreflightReport, ShellError> {
    let path = absolute_path(&req.safe_dir, "safe_dir")?;
    safe_preflight::validate_or_patch_safe_dir(&path, req.mode)
        .map_err(|error| burst_err(error.code(), &format!("SAFE 预检失败: {error}")))
}

pub fn cancel_burst_safe_export(state: &InsarBurstSafeRuntimeState, run_key: &str) -> bool {
    state.cancel_run(run_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let serial = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "eostage-burst-safe-{}-{serial}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn classic_tiff(width: u32, height: u32) -> Vec<u8> {
        let data_offset = 8 + 2 + 4 * 12 + 4;
        let mut bytes = b"II\x2a\x00\x08\x00\x00\x00\x04\x00".to_vec();
        for (tag, value) in [
            (256_u16, width),
            (257, height),
            (273, data_offset),
            (279, 8_u32),
        ] {
            bytes.extend_from_slice(&tag.to_le_bytes());
            bytes.extend_from_slice(&4_u16.to_le_bytes());
            bytes.extend_from_slice(&1_u32.to_le_bytes());
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0]);
        bytes
    }

    fn write_valid_safe(safe: &Path) {
        fs::create_dir_all(safe.join("annotation")).unwrap();
        fs::create_dir_all(safe.join("measurement")).unwrap();
        fs::write(safe.join("manifest.safe"), "<xml/>\n").unwrap();
        fs::write(
            safe.join("measurement/iw1.tiff"),
            classic_tiff(21351, 17019),
        )
        .unwrap();
        fs::write(
            safe.join("annotation/iw1.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<product xmlns="urn:sentinel:test">
  <imageAnnotation><imageInformation>
    <numberOfSamples>21351</numberOfSamples>
    <sliceList count="1"><slice count="1">keep</slice></sliceList>
  </imageInformation></imageAnnotation>
  <swathTiming><samplesPerBurst>21351</samplesPerBurst></swathTiming>
</product>
"#,
        )
        .unwrap();
    }

    fn entries(root: &Path) -> Vec<PathBuf> {
        let mut entries = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        entries.sort();
        entries
    }

    #[test]
    fn validate_safe_directory_uses_pure_rust_without_conda_or_python() {
        let scratch = Scratch::new();
        let safe = scratch.0.join("input.SAFE");
        write_valid_safe(&safe);
        let before = fs::read(safe.join("annotation/iw1.xml")).unwrap();

        let report = validate_safe_directory(&SafePreflightRequest {
            safe_dir: display_path(&safe),
            mode: SafePreflightMode::InspectOnly,
        })
        .expect("pure-Rust SAFE validation succeeds without a Python runtime");

        assert!(report.overall_ok);
        assert_eq!(report.swaths.len(), 1);
        assert_eq!(report.swaths[0].tiff_image_width, 21351);
        assert_eq!(before, fs::read(safe.join("annotation/iw1.xml")).unwrap());
    }

    #[test]
    fn export_job_uses_canonical_input_and_host_owned_empty_staging() {
        let scratch = Scratch::new();
        let input = scratch.0.join("burst input");
        fs::create_dir(&input).unwrap();
        let raw_input = format!("  {}  ", input.display());
        let canonical_input = validate_input_dir(&raw_input).unwrap();
        assert_eq!(canonical_input, fs::canonicalize(&input).unwrap());

        let output = scratch.0.join("safe output");
        fs::create_dir(&output).unwrap();
        let staging = output.join(".eostage-burst2safe-host-owned");
        fs::create_dir(&staging).unwrap();

        let job = build_export_job(&canonical_input, &output, &staging, true);
        assert_eq!(job["burst_input_dir"], display_path(&canonical_input));
        assert_eq!(job["output_dir"], display_path(&output));
        assert_eq!(job["staging_dir"], display_path(&staging));
        assert_eq!(job["all_anns"], true);
        assert_eq!(staging.parent(), Some(output.as_path()));
        assert!(staging
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(".eostage-burst2safe-")));
        assert_eq!(fs::read_dir(&staging).unwrap().count(), 0);
    }

    #[test]
    fn export_rejects_nested_output_and_incomplete_pairs_without_disk_side_effects() {
        let scratch = Scratch::new();
        let complete_input = scratch.0.join("complete-bursts");
        fs::create_dir(&complete_input).unwrap();
        fs::write(complete_input.join("iw1.tiff"), classic_tiff(2, 2)).unwrap();
        fs::write(complete_input.join("iw1.xml"), "<xml/>\n").unwrap();
        let nested_output = complete_input.join("nested-output");
        let before_nested = entries(&scratch.0);

        let nested_error = export_local_bursts_to_safe(
            &InsarBurstSafeRuntimeState::new(),
            &scratch.0.join("app-data"),
            &BurstSafeExportRequest {
                burst_input_dir: display_path(&complete_input),
                output_dir: display_path(&nested_output),
                ..Default::default()
            },
        )
        .expect_err("output inside the burst input directory must be rejected");

        assert_eq!(nested_error.code, "BURST_OUTPUT_DIR_INVALID");
        assert!(!nested_output.exists());
        assert_eq!(before_nested, entries(&scratch.0));

        let incomplete_input = scratch.0.join("incomplete-bursts");
        fs::create_dir(&incomplete_input).unwrap();
        fs::write(incomplete_input.join("iw1.tiff"), classic_tiff(2, 2)).unwrap();
        let output = scratch.0.join("export-output");
        let before_incomplete = entries(&scratch.0);

        let incomplete_error = export_local_bursts_to_safe(
            &InsarBurstSafeRuntimeState::new(),
            &scratch.0.join("app-data"),
            &BurstSafeExportRequest {
                burst_input_dir: display_path(&incomplete_input),
                output_dir: display_path(&output),
                ..Default::default()
            },
        )
        .expect_err("an incomplete TIFF/XML burst pair must fail closed");

        assert_eq!(incomplete_error.code, "BURST_ASSET_PAIR_INCOMPLETE");
        assert!(!output.exists());
        assert_eq!(before_incomplete, entries(&scratch.0));
    }
}
