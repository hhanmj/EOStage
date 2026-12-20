//! Free-space guard of the download engine (PM decision 2026-10-26, A1 §3.1):
//! a task pauses when the drive of its output root runs low. The policy is
//! `insar_core::storage_guard::DiskLowPolicy`; this module only measures.
//! Nothing here takes an Agent permission mode: the guard runs for every task
//! whatever started it.

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use insar_core::storage_guard::DiskLowPolicy;
use insar_core::TaskPauseReason;

/// Soft bound for a live volume free-space probe. A wedged network/SMB volume
/// times out here and fails open (`Allow` / `None`) instead of freezing the
/// download coordinator or `Resume`.
pub const DEFAULT_FREE_SPACE_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_WAIT_SLICE: Duration = Duration::from_millis(50);

/// Free and total bytes of one volume as seen by this process (quota-aware).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeSpace {
    pub free_bytes: u64,
    pub total_bytes: u64,
}

/// Measures the volume holding a path. `None` means unknown, and an unknown
/// volume is never refused: the write itself still reports a real failure.
pub trait FreeSpaceProbe: Send + Sync {
    fn volume_space(&self, path: &Path) -> Option<VolumeSpace>;

    /// Resolves the canonical mount root for `path` (for example a Windows
    /// NTFS directory mount point, drive root, or UNC share) after a successful
    /// `volume_space` measurement. Non-system/test probes default to `None` so
    /// synthetic UNC paths never trigger OS network calls.
    fn resolve_mount_root(&self, _path: &Path) -> Option<PathBuf> {
        None
    }

    /// How long a completed measurement stays fresh before being re-probed.
    /// Real system probes default to a longer window (`10s`) so a slow store
    /// scan never re-expires measurements every pass; fast in-process test
    /// probes can override this to stay reactive.
    fn freshness_ttl(&self) -> Duration {
        CoordinatorDiskGuard::FRESH_FOR
    }
}

/// The operating system's view (`GetDiskFreeSpaceExW` / `statvfs`) of the
/// nearest existing ancestor of the path, since an output root is created
/// only when its first file is written.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemFreeSpaceProbe;

impl FreeSpaceProbe for SystemFreeSpaceProbe {
    fn volume_space(&self, path: &Path) -> Option<VolumeSpace> {
        let existing = path
            .ancestors()
            .filter(|candidate| !candidate.as_os_str().is_empty())
            .find(|candidate| candidate.is_dir())?;
        platform_volume_space(existing)
    }

    #[cfg(windows)]
    fn resolve_mount_root(&self, path: &Path) -> Option<PathBuf> {
        resolve_volume_mount_root(path)
    }
}

/// The probe every default construction uses: the operating system's view in
/// production builds; in test builds (this crate's unit tests, or the
/// `test-plenty-disk-space` feature that dependants enable only through
/// dev-dependencies) a volume with plenty of space, so a nearly full
/// development drive never pauses an unrelated test.
pub fn default_free_space_probe() -> std::sync::Arc<dyn FreeSpaceProbe> {
    #[cfg(any(test, feature = "test-plenty-disk-space"))]
    {
        std::sync::Arc::new(test_support::TestFreeSpaceProbe)
    }
    #[cfg(not(any(test, feature = "test-plenty-disk-space")))]
    {
        std::sync::Arc::new(SystemFreeSpaceProbe)
    }
}

/// Test builds only: the default probe and a process-wide knob for the one
/// kind of test that must drive a default-constructed service low.
#[cfg(any(test, feature = "test-plenty-disk-space"))]
pub mod test_support {
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{FreeSpaceProbe, VolumeSpace};

    const PLENTY: u64 = u64::MAX;
    /// Total size reported once a test sets the free bytes: 20 GiB, so the
    /// 2 GiB absolute floor is the larger one.
    pub const TEST_VOLUME_TOTAL_BYTES: u64 = 20 << 30;
    static FREE_BYTES: AtomicU64 = AtomicU64::new(PLENTY);

    /// `None` restores plenty of space. Process-wide: use it only in a test
    /// binary of its own.
    pub fn set_default_probe_free_bytes(free_bytes: Option<u64>) {
        FREE_BYTES.store(free_bytes.unwrap_or(PLENTY), Ordering::SeqCst);
    }

    #[derive(Clone, Copy, Debug, Default)]
    pub struct TestFreeSpaceProbe;

    impl FreeSpaceProbe for TestFreeSpaceProbe {
        fn volume_space(&self, _path: &Path) -> Option<VolumeSpace> {
            match FREE_BYTES.load(Ordering::SeqCst) {
                PLENTY => Some(VolumeSpace {
                    free_bytes: 1 << 50,
                    total_bytes: 1 << 51,
                }),
                free_bytes => Some(VolumeSpace {
                    free_bytes,
                    total_bytes: TEST_VOLUME_TOTAL_BYTES,
                }),
            }
        }

        fn freshness_ttl(&self) -> std::time::Duration {
            std::time::Duration::from_secs(1)
        }
    }
}

/// The drive or volume prefix shown to the user (`F:`, `\\server\share`) or
/// the root directory; `None` when the path names neither (the UI shows
/// 未知盘符).
pub fn drive_label(path: &Path) -> Option<String> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => Some(prefix.as_os_str().to_string_lossy().into_owned()),
        Some(Component::RootDir) => Some(std::path::MAIN_SEPARATOR.to_string()),
        _ => None,
    }
}

/// The pause reason when the volume of `output_root` is below the policy's
/// floor, `remaining_file_bytes` being the unwritten bytes of the current
/// file when known.
pub fn disk_low_reason(
    probe: &dyn FreeSpaceProbe,
    policy: &DiskLowPolicy,
    output_root: &Path,
    remaining_file_bytes: Option<u64>,
) -> Option<TaskPauseReason> {
    let space = probe.volume_space(output_root)?;
    evaluate_space(policy, space, output_root, remaining_file_bytes)
}

/// `disk_low_reason` for a measurement already taken.
pub fn evaluate_space(
    policy: &DiskLowPolicy,
    space: VolumeSpace,
    output_root: &Path,
    remaining_file_bytes: Option<u64>,
) -> Option<TaskPauseReason> {
    policy.evaluate(
        space.free_bytes,
        space.total_bytes,
        remaining_file_bytes,
        drive_label(output_root).as_deref(),
    )
}

/// The reason to refuse a resume: one measurement of the output volume
/// against the drive floor, raised to the threshold recorded on the task's
/// engine pause (which may include the file rule) while that pause names the
/// same drive. An unmeasurable volume never refuses.
pub fn disk_low_resume_reason(
    probe: &dyn FreeSpaceProbe,
    policy: &DiskLowPolicy,
    output_root: &Path,
    recorded: Option<&TaskPauseReason>,
) -> Option<TaskPauseReason> {
    let space = probe.volume_space(output_root)?;
    let drive = drive_label(output_root);
    let recorded_threshold = recorded
        .filter(|reason| reason.drive == drive)
        .map(|reason| reason.threshold_bytes);
    insar_core::storage_guard::below(
        space.free_bytes,
        policy.resume_threshold_bytes(space.total_bytes, recorded_threshold),
        drive.as_deref(),
    )
}

/// Result of a bounded, single-flight free-space probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundedProbeOutcome {
    Completed(Option<VolumeSpace>),
    TimedOut,
    Stopped,
}

#[derive(Default)]
struct ProbeSlotState {
    running: bool,
    generation: u64,
    last: Option<Option<VolumeSpace>>,
    timeout_until: Option<Instant>,
}

struct InFlightVolumeProbe {
    state: Mutex<ProbeSlotState>,
    done: Condvar,
}

impl Default for InFlightVolumeProbe {
    fn default() -> Self {
        Self {
            state: Mutex::new(ProbeSlotState::default()),
            done: Condvar::new(),
        }
    }
}

/// Pure lexical normalizer for paths (ZERO filesystem syscalls). On Windows-
/// shaped strings, strips `\\?\UNC\` / `\\?\` verbatim prefixes, converts `/`
/// to `\`, uppercases drive letters, lowercases `\\server\share`, and preserves
/// directory segments (never truncating NTFS directory mount points like
/// `C:\mounts\sar_50tb` back to `C:\`), trimming trailing `\` except bare
/// drive roots (`Z:\`).
#[cfg(any(windows, test))]
pub(crate) fn normalize_path_lexical_str(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return PathBuf::new();
    }
    let normalized = trimmed.replace('/', "\\");
    if let Some(rest) = normalized
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| normalized.strip_prefix(r"\\?\unc\"))
    {
        return normalize_unc_lexical(rest);
    }
    let without_verbatim = normalized.strip_prefix(r"\\?\").unwrap_or(&normalized);
    if let Some(rest) = without_verbatim.strip_prefix(r"\\") {
        return normalize_unc_lexical(rest);
    }
    let bytes = without_verbatim.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_uppercase();
        let rest = without_verbatim[2..].trim_end_matches('\\');
        if rest.is_empty() {
            return PathBuf::from(format!(r"{drive}:\"));
        }
        let rest = if rest.starts_with('\\') {
            rest.to_owned()
        } else {
            format!(r"\{rest}")
        };
        return PathBuf::from(format!(r"{drive}:{rest}"));
    }
    PathBuf::from(trimmed)
}

#[cfg(any(windows, test))]
fn normalize_unc_lexical(rest: &str) -> PathBuf {
    let mut parts = rest.split('\\').filter(|p| !p.is_empty());
    let (Some(server), Some(share)) = (parts.next(), parts.next()) else {
        return PathBuf::from(format!(r"\\{}", rest.trim_end_matches('\\')));
    };
    let tail: Vec<&str> = parts.collect();
    if tail.is_empty() {
        PathBuf::from(format!(
            r"\\{}\{}",
            server.to_ascii_lowercase(),
            share.to_ascii_lowercase()
        ))
    } else {
        PathBuf::from(format!(
            r"\\{}\{}\{}",
            server.to_ascii_lowercase(),
            share.to_ascii_lowercase(),
            tail.join("\\")
        ))
    }
}

/// Pure lexical normalization of `path` with zero filesystem syscalls.
pub fn volume_probe_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        normalize_path_lexical_str(&path.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

#[cfg(windows)]
fn resolve_volume_mount_root(path: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;

    let ancestor = path
        .ancestors()
        .filter(|candidate| !candidate.as_os_str().is_empty())
        .find(|candidate| candidate.exists())?;
    let wide = ancestor
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    let mut buf = vec![0_u16; wide.len().max(260)];
    // SAFETY: `wide` is a NUL-terminated UTF-16 path and `buf` is writable storage
    // whose exact element capacity is passed to `GetVolumePathNameW`.
    let ok = unsafe { GetVolumePathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
    if len == 0 {
        return None;
    }
    let resolved = std::ffi::OsString::from_wide(&buf[..len]);
    // Preserve the full resolved NTFS mount root (e.g. `C:\mounts\sar_50tb` or
    // `Z:\` or `\\server\share`) instead of truncating back to the host drive.
    Some(normalize_path_lexical_str(&resolved.to_string_lossy()))
}

const MAX_RESOLVED_MOUNT_ROOTS: usize = 1024;
/// Global cap on concurrently blocked background probe threads across all
/// uncached/cold volume paths so an offline hung drive cannot spawn unbounded
/// threads.
pub const MAX_CONCURRENT_INFLIGHT_PROBES: usize = 8;

struct InFlightProbePermit(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for InFlightProbePermit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_inflight_slot(counter: &std::sync::atomic::AtomicUsize, cap: usize) -> bool {
    let mut current = counter.load(Ordering::Acquire);
    loop {
        if current >= cap {
            return false;
        }
        match counter.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(observed) => current = observed,
        }
    }
}

/// Default negative-cache window after a single-flight probe times out so
/// repeated user clicks or optimistic-lock retries do not stack full `2s` waits.
pub const DEFAULT_TIMEOUT_BACKOFF_FOR: Duration = Duration::from_secs(30);

/// Runs at most one background free-space probe thread per volume key. Calls
/// that exceed `timeout` return `TimedOut` while leaving the single in-flight
/// thread marked running and recording a short timeout negative cache, so a
/// wedged SMB/network mount can never spawn unbounded threads or stall retries.
///
/// Fast-path lookups NEVER perform filesystem syscalls; mount-root resolution
/// runs strictly inside the bounded probe worker thread via
/// `FreeSpaceProbe::resolve_mount_root` only after `volume_space` succeeds,
/// populating `resolved_mount_roots` for subsequent deduplication/fan-out.
pub struct SingleFlightFreeSpaceRunner {
    slots: Mutex<HashMap<PathBuf, Arc<InFlightVolumeProbe>>>,
    resolved_mount_roots: Arc<Mutex<HashMap<PathBuf, PathBuf>>>,
    inflight_probes: Arc<std::sync::atomic::AtomicUsize>,
    timeout_backoff: Duration,
    #[cfg(test)]
    mount_resolver: Option<fn(&Path) -> Option<PathBuf>>,
}

fn shared_inflight_probe_counter() -> Arc<std::sync::atomic::AtomicUsize> {
    static INFLIGHT: OnceLock<Arc<std::sync::atomic::AtomicUsize>> = OnceLock::new();
    Arc::clone(INFLIGHT.get_or_init(|| Arc::new(std::sync::atomic::AtomicUsize::new(0))))
}

impl Default for SingleFlightFreeSpaceRunner {
    fn default() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            resolved_mount_roots: Arc::new(Mutex::new(HashMap::new())),
            inflight_probes: shared_inflight_probe_counter(),
            timeout_backoff: DEFAULT_TIMEOUT_BACKOFF_FOR,
            #[cfg(test)]
            mount_resolver: None,
        }
    }
}

impl SingleFlightFreeSpaceRunner {
    /// Zero-syscall fast-path key lookup: uses a previously resolved real mount
    /// root if cached, else the lexically normalized path itself (so distinct
    /// NTFS mount points never prematurely collapse before resolution).
    pub fn lookup_probe_key(&self, path: &Path) -> PathBuf {
        let normalized = volume_probe_key(path);
        let cache = self
            .resolved_mount_roots
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        cache.get(&normalized).cloned().unwrap_or(normalized)
    }

    fn record_resolved_mount_root(
        cache: &Mutex<HashMap<PathBuf, PathBuf>>,
        normalized_path: PathBuf,
        resolved_root: PathBuf,
    ) {
        let mut guard = cache.lock().unwrap_or_else(|err| err.into_inner());
        if guard.len() >= MAX_RESOLVED_MOUNT_ROOTS && !guard.contains_key(&normalized_path) {
            guard.clear();
        }
        guard.insert(normalized_path, resolved_root);
    }

    pub fn is_running(&self, key: &Path) -> bool {
        let slot = self
            .slots
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(key)
            .cloned();
        slot.is_some_and(|slot| {
            slot.state
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .running
        })
    }

    /// Ensures at most one probe thread is running for `key` and returns the
    /// slot + target generation without waiting for completion.
    fn start_or_join_probe_for_key(
        &self,
        probe: Arc<dyn FreeSpaceProbe>,
        path: &Path,
        key: &Path,
    ) -> Option<(Arc<InFlightVolumeProbe>, u64)> {
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(|err| err.into_inner());
            Arc::clone(
                slots
                    .entry(key.to_path_buf())
                    .or_insert_with(|| Arc::new(InFlightVolumeProbe::default())),
            )
        };
        let mut state = slot.state.lock().unwrap_or_else(|err| err.into_inner());
        let generation = if state.running {
            state.generation
        } else {
            // Reserve a global in-flight probe slot before spawning so cold
            // uncached paths on a hung drive can never spawn unbounded threads.
            if !try_acquire_inflight_slot(&self.inflight_probes, MAX_CONCURRENT_INFLIGHT_PROBES) {
                return None;
            }
            state.running = true;
            state.generation = state.generation.wrapping_add(1);
            let generation = state.generation;
            let worker_slot = Arc::clone(&slot);
            let worker_path = path.to_path_buf();
            let normalized_worker_path = volume_probe_key(&worker_path);
            let mount_cache = Arc::clone(&self.resolved_mount_roots);
            let permit = InFlightProbePermit(Arc::clone(&self.inflight_probes));
            #[cfg(test)]
            let mount_resolver = self.mount_resolver;
            let spawned = thread::Builder::new()
                .name("insar-disk-probe".to_owned())
                .spawn(move || {
                    let _permit = permit;
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        probe.volume_space(&worker_path)
                    }))
                    .ok()
                    .flatten();
                    // Resolve the mount root only after `volume_space` succeeds
                    // so unreachable/unknown volumes never pay a redundant OS
                    // mount-root lookup (e.g. Win32 GetVolumePathNameW on a
                    // synthetic or offline UNC path).
                    let resolved_root = if result.is_some() {
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            #[cfg(test)]
                            if let Some(resolver) = mount_resolver {
                                return resolver(&worker_path);
                            }
                            probe.resolve_mount_root(&worker_path)
                        }))
                        .ok()
                        .flatten()
                    } else {
                        None
                    };
                    let mut state = worker_slot
                        .state
                        .lock()
                        .unwrap_or_else(|err| err.into_inner());
                    if state.generation == generation {
                        // Publish the resolved mount root only once volume_space
                        // completes so an in-flight/timed-out slot never splits
                        // its identity away from its timeout negative cache.
                        if let Some(root) = resolved_root {
                            Self::record_resolved_mount_root(
                                &mount_cache,
                                normalized_worker_path,
                                root,
                            );
                        }
                        state.last = Some(result);
                        state.timeout_until = None;
                        state.running = false;
                        worker_slot.done.notify_all();
                    }
                });
            if spawned.is_err() {
                state.last = Some(None);
                state.running = false;
                return None;
            }
            generation
        };
        drop(state);
        Some((slot, generation))
    }

    pub fn measure(
        &self,
        probe: Arc<dyn FreeSpaceProbe>,
        path: &Path,
        timeout: Duration,
        stopping: &AtomicBool,
    ) -> BoundedProbeOutcome {
        if stopping.load(Ordering::Acquire) {
            return BoundedProbeOutcome::Stopped;
        }
        let key = self.lookup_probe_key(path);
        // Short-circuit immediately during the timeout negative-cache window so
        // repeated Resume clicks or lock retries never stack full probe waits.
        if let Some(slot) = self
            .slots
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(&key)
            .cloned()
        {
            let state = slot.state.lock().unwrap_or_else(|err| err.into_inner());
            if state
                .timeout_until
                .is_some_and(|until| Instant::now() < until)
            {
                return BoundedProbeOutcome::TimedOut;
            }
        }
        let Some((slot, target_generation)) = self.start_or_join_probe_for_key(probe, path, &key)
        else {
            return BoundedProbeOutcome::Completed(None);
        };
        let deadline = Instant::now() + timeout;
        let mut state = slot.state.lock().unwrap_or_else(|err| err.into_inner());
        loop {
            if !state.running && state.generation >= target_generation {
                return BoundedProbeOutcome::Completed(state.last.flatten());
            }
            if stopping.load(Ordering::Acquire) {
                return BoundedProbeOutcome::Stopped;
            }
            let now = Instant::now();
            if now >= deadline {
                state.timeout_until = Some(now + self.timeout_backoff);
                return BoundedProbeOutcome::TimedOut;
            }
            let wait = deadline
                .saturating_duration_since(now)
                .min(PROBE_WAIT_SLICE);
            state = slot
                .done
                .wait_timeout(state, wait)
                .unwrap_or_else(|err| err.into_inner())
                .0;
        }
    }
}

/// Process-wide single-flight runner used by `Resume` and callers outside the
/// download coordinator, so repeated calls against a wedged volume never spawn
/// multiple blocked threads.
pub fn shared_free_space_runner() -> &'static SingleFlightFreeSpaceRunner {
    static RUNNER: OnceLock<SingleFlightFreeSpaceRunner> = OnceLock::new();
    RUNNER.get_or_init(SingleFlightFreeSpaceRunner::default)
}

/// `disk_low_resume_reason` with a bounded single-flight probe. A timed-out or
/// stopped probe fails open (`None`), matching the invariant that an unknown
/// volume never refuses a download.
pub fn disk_low_resume_reason_bounded(
    probe: Arc<dyn FreeSpaceProbe>,
    policy: &DiskLowPolicy,
    output_root: &Path,
    recorded: Option<&TaskPauseReason>,
    timeout: Duration,
) -> Option<TaskPauseReason> {
    let never_stop = AtomicBool::new(false);
    let space = match shared_free_space_runner().measure(probe, output_root, timeout, &never_stop) {
        BoundedProbeOutcome::Completed(space) => space?,
        BoundedProbeOutcome::TimedOut => {
            let label = drive_label(output_root).unwrap_or_else(|| "unknown".to_owned());
            eprintln!("free space probe timed out during resume; allowing download: drive={label}");
            return None;
        }
        BoundedProbeOutcome::Stopped => return None,
    };
    let drive = drive_label(output_root);
    let recorded_threshold = recorded
        .filter(|reason| reason.drive == drive)
        .map(|reason| reason.threshold_bytes);
    insar_core::storage_guard::below(
        space.free_bytes,
        policy.resume_threshold_bytes(space.total_bytes, recorded_threshold),
        drive.as_deref(),
    )
}

/// One diagnostic line per task per coordinator lifetime when the output
/// volume cannot be measured (the guard then allows the download). The line
/// names the task only, never a path.
#[derive(Debug, Default)]
pub struct DiskProbeFailureLog {
    logged: std::collections::HashSet<String>,
}

impl DiskProbeFailureLog {
    /// The line to emit the first time `task_id` is observed, else `None`.
    pub fn observe(&mut self, task_id: &str) -> Option<String> {
        self.logged.insert(task_id.to_owned()).then(|| {
            format!(
                "free space of the output volume is unknown; the disk-low guard allows downloads: task_id={task_id}"
            )
        })
    }
}

/// The string handed to `GetDiskFreeSpaceExW`: a UNC root (`\\server\share`)
/// is only accepted with a trailing separator, and a trailing separator is
/// harmless for every other directory, so one is always present.
pub fn volume_query_path(directory: &Path) -> std::ffi::OsString {
    let mut query = directory.as_os_str().to_owned();
    let text = query.to_string_lossy();
    if !(text.ends_with('\\') || text.ends_with('/')) {
        query.push(std::path::MAIN_SEPARATOR_STR);
    }
    query
}

#[cfg(windows)]
fn platform_volume_space(directory: &Path) -> Option<VolumeSpace> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide = volume_query_path(directory)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    let mut available = 0_u64;
    let mut total = 0_u64;
    let mut free = 0_u64;
    // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the call
    // and the three out-pointers refer to live, writable u64 locals.
    let status =
        unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
    (status != 0).then_some(VolumeSpace {
        free_bytes: available,
        total_bytes: total,
    })
}

#[cfg(unix)]
#[allow(clippy::useless_conversion)]
fn platform_volume_space(directory: &Path) -> Option<VolumeSpace> {
    use std::os::unix::ffi::OsStrExt;

    let path = std::ffi::CString::new(directory.as_os_str().as_bytes()).ok()?;
    let mut facts = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is NUL-terminated and `facts` is writable storage for
    // exactly one statvfs record that is read only after success.
    let status = unsafe { libc::statvfs(path.as_ptr(), facts.as_mut_ptr()) };
    if status != 0 {
        return None;
    }
    // SAFETY: statvfs returned success, so the record is initialized.
    let facts = unsafe { facts.assume_init() };
    let unit = u64::from(facts.f_frsize);
    Some(VolumeSpace {
        free_bytes: u64::from(facts.f_bavail).checked_mul(unit)?,
        total_bytes: u64::from(facts.f_blocks).checked_mul(unit)?,
    })
}

#[cfg(not(any(windows, unix)))]
fn platform_volume_space(_directory: &Path) -> Option<VolumeSpace> {
    None
}

/// Where the coordinator writes its probe-failure line.
pub type DiskProbeLogSink = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

/// The production sink, like the scheduler's other bounded diagnostics.
pub fn stderr_disk_probe_log() -> DiskProbeLogSink {
    std::sync::Arc::new(|line: &str| eprintln!("{line}"))
}

/// What the scheduling pass may do for a task about to open an item.
pub(crate) enum CachedDiskVerdict {
    /// No measurement younger than `FRESH_FOR`: one is taken outside the
    /// Store lock before the next pass, and no item opens in this one.
    Pending,
    Allow,
    Low(TaskPauseReason),
}

/// The coordinator's view of output volumes. Every measurement runs on a
/// single-flight background probe thread outside the shared Store lock and is
/// bounded by `probe_timeout`. Scheduling and progress paths only read cached
/// measurements and request refreshes for stale/missing roots, so a wedged
/// network/SMB volume can never stall the coordinator, `Pause`, or `Resume`.
pub(crate) struct CoordinatorDiskGuard {
    probe: Arc<dyn FreeSpaceProbe>,
    log: DiskProbeLogSink,
    policy: DiskLowPolicy,
    runner: SingleFlightFreeSpaceRunner,
    probe_timeout: Duration,
    measured: HashMap<PathBuf, (Instant, Duration, Option<VolumeSpace>)>,
    wanted: BTreeSet<PathBuf>,
    failures: DiskProbeFailureLog,
    timeout_logged: HashMap<PathBuf, Instant>,
    iteration_start: Instant,
    #[cfg(test)]
    key_fn: Option<fn(&Path) -> PathBuf>,
}

impl CoordinatorDiskGuard {
    /// Production measurement freshness window: long enough that a slow store
    /// scan (>1s) never re-expires a fresh probe reading on every pass.
    pub(crate) const FRESH_FOR: Duration = Duration::from_secs(10);
    /// When a probe times out against a wedged/slow network volume, fail open
    /// to `Allow` for this window instead of re-blocking every second.
    pub(crate) const TIMEOUT_BACKOFF_FOR: Duration = Duration::from_secs(30);
    const TIMEOUT_LOG_INTERVAL: Duration = Duration::from_secs(60);

    #[cfg(test)]
    pub(crate) fn new(probe: Arc<dyn FreeSpaceProbe>, log: DiskProbeLogSink) -> Self {
        Self::new_with_timeout(probe, log, DEFAULT_FREE_SPACE_PROBE_TIMEOUT)
    }

    pub(crate) fn new_with_timeout(
        probe: Arc<dyn FreeSpaceProbe>,
        log: DiskProbeLogSink,
        probe_timeout: Duration,
    ) -> Self {
        Self {
            probe,
            log,
            policy: DiskLowPolicy::default(),
            runner: SingleFlightFreeSpaceRunner::default(),
            probe_timeout,
            measured: HashMap::new(),
            wanted: BTreeSet::new(),
            failures: DiskProbeFailureLog::default(),
            timeout_logged: HashMap::new(),
            iteration_start: Instant::now(),
            #[cfg(test)]
            key_fn: None,
        }
    }

    #[cfg(test)]
    fn probe_key(&self, path: &Path) -> PathBuf {
        if let Some(key_fn) = self.key_fn {
            key_fn(path)
        } else {
            self.runner.lookup_probe_key(path)
        }
    }

    #[cfg(not(test))]
    fn probe_key(&self, path: &Path) -> PathBuf {
        self.runner.lookup_probe_key(path)
    }

    /// Marks the start of a coordinator iteration: a pause decision needs a
    /// measurement taken after this point, so a volume the user has just
    /// freed is never paused on a reading from before the resume.
    pub(crate) fn begin_iteration(&mut self) {
        self.iteration_start = Instant::now();
    }

    /// Call without the Store lock. Returns whether anything was measured.
    #[cfg(test)]
    pub(crate) fn refresh_wanted(&mut self) -> bool {
        self.refresh_wanted_until(&AtomicBool::new(false))
    }

    /// Bounded, single-flight refresh outside the Store lock. Groups roots by
    /// canonical `volume_key` first so each volume is probed at most once per
    /// pass, runs distinct volumes concurrently under one shared deadline, and
    /// fans each volume's result out to every root sharing that key.
    pub(crate) fn refresh_wanted_until(&mut self, stopping: &AtomicBool) -> bool {
        if self.wanted.is_empty() {
            return false;
        }
        let deadline = Instant::now() + self.probe_timeout;
        let fresh_ttl = self.probe.freshness_ttl();
        let mut by_key = std::collections::BTreeMap::<PathBuf, Vec<PathBuf>>::new();
        for root in std::mem::take(&mut self.wanted) {
            by_key.entry(self.probe_key(&root)).or_default().push(root);
        }
        let mut updated = false;
        let mut pending: Vec<(PathBuf, Vec<PathBuf>, Arc<InFlightVolumeProbe>, u64)> = Vec::new();
        for (key, roots) in by_key {
            if stopping.load(Ordering::Acquire) {
                return updated;
            }
            if self.runner.is_running(&key) {
                // Previous probe thread for this volume is still wedged: never
                // spawn another thread and never block the coordinator again.
                let now = Instant::now();
                for root in roots {
                    self.measured
                        .insert(root, (now, Self::TIMEOUT_BACKOFF_FOR, None));
                }
                self.note_timeout(&key);
                updated = true;
                continue;
            }
            match self
                .runner
                .start_or_join_probe_for_key(Arc::clone(&self.probe), &roots[0], &key)
            {
                Some((slot, generation)) => pending.push((key, roots, slot, generation)),
                None => {
                    let now = Instant::now();
                    for root in roots {
                        self.measured.insert(root, (now, fresh_ttl, None));
                    }
                    updated = true;
                }
            }
        }
        while !pending.is_empty() {
            let mut still_running = Vec::with_capacity(pending.len());
            for (key, roots, slot, target_generation) in pending {
                let completed = {
                    let state = slot.state.lock().unwrap_or_else(|err| err.into_inner());
                    if !state.running && state.generation >= target_generation {
                        Some(state.last.flatten())
                    } else {
                        None
                    }
                };
                if let Some(space) = completed {
                    let now = Instant::now();
                    for root in roots {
                        self.measured.insert(root, (now, fresh_ttl, space));
                    }
                    updated = true;
                } else {
                    still_running.push((key, roots, slot, target_generation));
                }
            }
            pending = still_running;
            if pending.is_empty() {
                break;
            }
            if stopping.load(Ordering::Acquire) {
                return updated;
            }
            let now = Instant::now();
            if now >= deadline {
                for (key, roots, _, _) in pending {
                    for root in roots {
                        self.measured
                            .insert(root, (now, Self::TIMEOUT_BACKOFF_FOR, None));
                    }
                    self.note_timeout(&key);
                    updated = true;
                }
                break;
            }
            thread::sleep(
                deadline
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(15)),
            );
        }
        updated
    }

    pub(crate) fn has_wanted(&self) -> bool {
        !self.wanted.is_empty()
    }

    /// Safe under the Store lock: never measures.
    pub(crate) fn cached_verdict(
        &mut self,
        task_id: &str,
        output_root: &Path,
        now: Instant,
    ) -> CachedDiskVerdict {
        match self.measured.get(output_root) {
            Some((at, ttl, space)) if now.saturating_duration_since(*at) < *ttl => {
                let current = *at >= self.iteration_start;
                match *space {
                    Some(space) => match evaluate_space(&self.policy, space, output_root, None) {
                        None => CachedDiskVerdict::Allow,
                        Some(reason) if current => CachedDiskVerdict::Low(reason),
                        Some(_) => {
                            self.wanted.insert(output_root.to_path_buf());
                            CachedDiskVerdict::Pending
                        }
                    },
                    None => {
                        self.note_unknown(task_id);
                        CachedDiskVerdict::Allow
                    }
                }
            }
            _ => {
                self.wanted.insert(output_root.to_path_buf());
                CachedDiskVerdict::Pending
            }
        }
    }

    /// Wait-free free-space lookup safe under the Store lock (`TASK-REG-016`):
    /// returns a fresh cached reading (< TTL) without probing, or queues
    /// `output_root` to be measured outside the Store lock on the next coordinator pass.
    pub(crate) fn cached_free_space(
        &mut self,
        output_root: &Path,
        now: Instant,
    ) -> Option<VolumeSpace> {
        if let Some((at, ttl, space)) = self.measured.get(output_root) {
            if now.saturating_duration_since(*at) < *ttl {
                return *space;
            }
        }
        self.wanted.insert(output_root.to_path_buf());
        None
    }

    /// Non-blocking check for `Message::Progress`: evaluates against the
    /// cached reading when fresh and queues an async single-flight refresh when
    /// stale or missing, so a slow/wedged volume never blocks progress handling.
    pub(crate) fn cached_verdict_while_writing(
        &mut self,
        task_id: &str,
        output_root: &Path,
        remaining_file_bytes: Option<u64>,
        now: Instant,
    ) -> Option<TaskPauseReason> {
        match self.measured.get(output_root) {
            Some((at, ttl, space)) if now.saturating_duration_since(*at) < *ttl => match *space {
                Some(space) => {
                    evaluate_space(&self.policy, space, output_root, remaining_file_bytes)
                }
                None => {
                    self.note_unknown(task_id);
                    None
                }
            },
            _ => {
                self.wanted.insert(output_root.to_path_buf());
                None
            }
        }
    }

    /// Evaluates a fresh reading recorded after `refresh_wanted_until` against
    /// an active writing task's last known remaining bytes, eliminating any
    /// phase-lock when `PROGRESS_PERSIST_INTERVAL == FRESH_FOR`.
    pub(crate) fn evaluate_cached_for_active(
        &self,
        output_root: &Path,
        remaining_file_bytes: Option<u64>,
        now: Instant,
    ) -> Option<TaskPauseReason> {
        let (at, ttl, space) = self.measured.get(output_root)?;
        if now.saturating_duration_since(*at) >= *ttl {
            return None;
        }
        evaluate_space(&self.policy, (*space)?, output_root, remaining_file_bytes)
    }

    fn note_unknown(&mut self, task_id: &str) {
        if let Some(line) = self.failures.observe(task_id) {
            (self.log)(&line);
        }
    }

    fn note_timeout(&mut self, key: &Path) {
        let now = Instant::now();
        let should_log = self
            .timeout_logged
            .get(key)
            .is_none_or(|last| now.saturating_duration_since(*last) >= Self::TIMEOUT_LOG_INTERVAL);
        if should_log {
            self.timeout_logged.insert(key.to_path_buf(), now);
            let label = drive_label(key).unwrap_or_else(|| "unknown".to_owned());
            (self.log)(&format!(
                "free space probe timed out; the disk-low guard fails open: drive={label}"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct CountingProbe {
        calls: AtomicUsize,
        space: Option<VolumeSpace>,
    }

    impl FreeSpaceProbe for CountingProbe {
        fn volume_space(&self, _path: &Path) -> Option<VolumeSpace> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.space
        }
    }

    fn isolated_guard(
        probe: Arc<dyn FreeSpaceProbe>,
        log: DiskProbeLogSink,
        timeout: Duration,
    ) -> CoordinatorDiskGuard {
        let mut guard = CoordinatorDiskGuard::new_with_timeout(probe, log, timeout);
        guard.runner.inflight_probes = Arc::new(AtomicUsize::new(0));
        guard
    }

    fn isolated_runner(
        mount_resolver: fn(&Path) -> Option<PathBuf>,
    ) -> SingleFlightFreeSpaceRunner {
        SingleFlightFreeSpaceRunner {
            inflight_probes: Arc::new(AtomicUsize::new(0)),
            mount_resolver: Some(mount_resolver),
            ..SingleFlightFreeSpaceRunner::default()
        }
    }

    #[test]
    fn cached_free_space_never_probes_and_triggers_external_refresh() {
        let probe = Arc::new(CountingProbe {
            calls: AtomicUsize::new(0),
            space: Some(VolumeSpace {
                free_bytes: 5 * 1024 * 1024 * 1024,
                total_bytes: 100 * 1024 * 1024 * 1024,
            }),
        });
        let mut guard = CoordinatorDiskGuard::new(probe.clone(), Arc::new(|_| {}));
        let root = Path::new("/tmp/eostage-waitfree-disk-guard");

        // Under the Store lock: cached lookup never calls probe and marks root wanted.
        assert_eq!(
            guard.cached_free_space(root, std::time::Instant::now()),
            None
        );
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
        assert!(guard.has_wanted());

        // Outside the Store lock: refresh_wanted measures once and populates cached lookup.
        assert!(guard.refresh_wanted());
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        assert!(!guard.has_wanted());

        let cached = guard.cached_free_space(root, std::time::Instant::now());
        assert_eq!(
            cached,
            Some(VolumeSpace {
                free_bytes: 5 * 1024 * 1024 * 1024,
                total_bytes: 100 * 1024 * 1024 * 1024,
            })
        );
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn hung_probe_is_single_flight_bounded_and_fails_open() {
        struct HungProbe {
            calls: AtomicUsize,
            release: Arc<(Mutex<bool>, Condvar)>,
        }
        impl FreeSpaceProbe for HungProbe {
            fn volume_space(&self, _path: &Path) -> Option<VolumeSpace> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let (lock, cvar) = &*self.release;
                let mut done = lock.lock().unwrap();
                while !*done {
                    done = cvar.wait(done).unwrap();
                }
                Some(VolumeSpace {
                    free_bytes: 10 << 30,
                    total_bytes: 20 << 30,
                })
            }
        }

        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let probe = Arc::new(HungProbe {
            calls: AtomicUsize::new(0),
            release: Arc::clone(&release),
        });
        let logs = Arc::new(Mutex::new(Vec::<String>::new()));
        let log_sink = Arc::clone(&logs);
        let mut guard = isolated_guard(
            probe.clone(),
            Arc::new(move |line| log_sink.lock().unwrap().push(line.to_owned())),
            Duration::from_millis(120),
        );
        let root = Path::new("/tmp/eostage-hung-disk-guard-test");
        let stopping = AtomicBool::new(false);

        assert!(matches!(
            guard.cached_verdict("t1", root, Instant::now()),
            CachedDiskVerdict::Pending
        ));
        let start = Instant::now();
        assert!(guard.refresh_wanted_until(&stopping));
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "bounded refresh must not wait on hung probe"
        );
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        assert!(matches!(
            guard.cached_verdict("t1", root, Instant::now()),
            CachedDiskVerdict::Allow
        ));
        // Second refresh while first probe thread is still wedged must NOT spawn another thread.
        guard.wanted.insert(root.to_path_buf());
        let start_second = Instant::now();
        assert!(guard.refresh_wanted_until(&stopping));
        assert!(start_second.elapsed() < Duration::from_millis(50));
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            logs.lock()
                .unwrap()
                .iter()
                .filter(|line| line.contains("timed out"))
                .count(),
            1,
            "timeout diagnostic must be rate-limited"
        );

        // Progress lookup never blocks or calls probe directly.
        assert_eq!(
            guard.cached_verdict_while_writing("t1", root, Some(1024), Instant::now()),
            None
        );
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);

        // Resume helper fails open promptly on a hung probe.
        let resume_start = Instant::now();
        assert_eq!(
            disk_low_resume_reason_bounded(
                probe.clone(),
                &DiskLowPolicy::default(),
                Path::new("/tmp/eostage-hung-resume-test"),
                None,
                Duration::from_millis(100),
            ),
            None
        );
        assert!(resume_start.elapsed() < Duration::from_secs(1));

        // Release blocked probe threads cleanly.
        {
            let (lock, cvar) = &*release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
    }

    #[test]
    fn refresh_wanted_probes_multiple_volumes_concurrently_under_one_deadline() {
        struct DelayedProbe {
            delay: Duration,
            calls: AtomicUsize,
        }
        impl FreeSpaceProbe for DelayedProbe {
            fn volume_space(&self, _path: &Path) -> Option<VolumeSpace> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                thread::sleep(self.delay);
                Some(VolumeSpace {
                    free_bytes: 10 << 30,
                    total_bytes: 20 << 30,
                })
            }
        }

        let probe = Arc::new(DelayedProbe {
            delay: Duration::from_millis(200),
            calls: AtomicUsize::new(0),
        });
        let mut guard = isolated_guard(probe.clone(), Arc::new(|_| {}), Duration::from_millis(600));
        #[cfg(windows)]
        let roots = [
            Path::new(r"C:\eostage-concurrent-vol-a"),
            Path::new(r"D:\eostage-concurrent-vol-b"),
            Path::new(r"Z:\eostage-concurrent-vol-c"),
        ];
        #[cfg(not(windows))]
        let roots = [
            Path::new("/tmp/eostage-concurrent-vol-a"),
            Path::new("/tmp/eostage-concurrent-vol-b"),
            Path::new("/tmp/eostage-concurrent-vol-c"),
        ];
        for root in roots {
            assert!(matches!(
                guard.cached_verdict("t1", root, Instant::now()),
                CachedDiskVerdict::Pending
            ));
        }

        let start = Instant::now();
        assert!(guard.refresh_wanted_until(&AtomicBool::new(false)));
        let elapsed = start.elapsed();
        assert_eq!(probe.calls.load(Ordering::SeqCst), 3);
        assert!(
            elapsed < Duration::from_millis(480),
            "expected concurrent probes (<480ms), took {elapsed:?}"
        );
        for root in roots {
            assert!(matches!(
                guard.cached_verdict("t1", root, Instant::now()),
                CachedDiskVerdict::Allow
            ));
        }
    }

    #[test]
    fn same_volume_roots_share_one_probe_and_fan_out_low_space_verdict() {
        fn shared_volume_key(_path: &Path) -> PathBuf {
            PathBuf::from("SHARED_VOL:")
        }

        let probe = Arc::new(CountingProbe {
            calls: AtomicUsize::new(0),
            space: Some(VolumeSpace {
                free_bytes: 1 << 30,
                total_bytes: 20 << 30,
            }),
        });
        let mut guard = isolated_guard(probe.clone(), Arc::new(|_| {}), Duration::from_millis(500));
        guard.key_fn = Some(shared_volume_key);
        guard.begin_iteration();
        let root_a = Path::new("/tmp/eostage-shared-vol/dir-a");
        let root_b = Path::new("/tmp/eostage-shared-vol/dir-b");
        assert!(matches!(
            guard.cached_verdict("t1", root_a, Instant::now()),
            CachedDiskVerdict::Pending
        ));
        assert!(matches!(
            guard.cached_verdict("t2", root_b, Instant::now()),
            CachedDiskVerdict::Pending
        ));

        assert!(guard.refresh_wanted_until(&AtomicBool::new(false)));
        assert_eq!(
            probe.calls.load(Ordering::SeqCst),
            1,
            "roots sharing a volume key must only probe once per pass"
        );
        let now = Instant::now();
        assert!(
            matches!(
                guard.cached_verdict("t1", root_a, now),
                CachedDiskVerdict::Low(_)
            ),
            "first root must receive low-space verdict"
        );
        assert!(
            matches!(guard.cached_verdict("t2", root_b, now), CachedDiskVerdict::Low(_)),
            "second root on the same volume must receive fanned-out low-space verdict, not fail-open"
        );
    }

    #[test]
    fn fresh_reading_survives_slow_store_scan_over_one_second() {
        let probe = Arc::new(CountingProbe {
            calls: AtomicUsize::new(0),
            space: Some(VolumeSpace {
                free_bytes: 10 << 30,
                total_bytes: 20 << 30,
            }),
        });
        let mut guard = isolated_guard(probe.clone(), Arc::new(|_| {}), Duration::from_millis(200));
        let root = Path::new("/tmp/eostage-slow-scan-ttl");
        assert!(matches!(
            guard.cached_verdict("t1", root, Instant::now()),
            CachedDiskVerdict::Pending
        ));
        assert!(guard.refresh_wanted_until(&AtomicBool::new(false)));
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);

        // Simulate a >1s store scan between refresh and cached_verdict.
        let after_slow_scan = Instant::now() + Duration::from_millis(1200);
        assert!(matches!(
            guard.cached_verdict("t1", root, after_slow_scan),
            CachedDiskVerdict::Allow
        ));
        assert!(!guard.has_wanted());
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn normalize_windows_volume_key_handles_verbatim_case_and_unc() {
        assert_eq!(
            normalize_path_lexical_str(r"\\?\z:\Student\data\"),
            PathBuf::from(r"Z:\Student\data")
        );
        assert_eq!(
            normalize_path_lexical_str("z:/other/dir"),
            PathBuf::from(r"Z:\other\dir")
        );
        assert_eq!(
            normalize_path_lexical_str(r"\\?\z:\"),
            PathBuf::from(r"Z:\")
        );
        assert_eq!(
            normalize_path_lexical_str(r"\\?\UNC\FileServer\ShareA\sub\dir\"),
            PathBuf::from(r"\\fileserver\sharea\sub\dir")
        );
        assert_eq!(
            normalize_path_lexical_str(r"\\FILESERVER\SHAREA\"),
            PathBuf::from(r"\\fileserver\sharea")
        );
        // Directory mount points MUST retain their full mount path instead of
        // collapsing back to the host drive letter `C:\`.
        assert_eq!(
            normalize_path_lexical_str(r"\\?\c:\mounts\sar_50tb\"),
            PathBuf::from(r"C:\mounts\sar_50tb")
        );
        assert_eq!(
            normalize_path_lexical_str(r"C:\temp\"),
            PathBuf::from(r"C:\temp")
        );
    }

    #[test]
    fn resolved_mount_roots_keep_ntfs_mount_points_distinct_and_merge_same_volume() {
        fn fake_resolver(path: &Path) -> Option<PathBuf> {
            let text = path.to_string_lossy();
            if text.contains("sar_50tb") {
                Some(normalize_path_lexical_str(r"C:\mounts\sar_50tb\"))
            } else if text.contains("temp") {
                Some(normalize_path_lexical_str(r"C:\"))
            } else if text.contains("shared-z") {
                Some(normalize_path_lexical_str(r"Z:\"))
            } else {
                None
            }
        }

        let probe = Arc::new(CountingProbe {
            calls: AtomicUsize::new(0),
            space: Some(VolumeSpace {
                free_bytes: 1 << 30,
                total_bytes: 20 << 30,
            }),
        });
        let mut guard = isolated_guard(probe.clone(), Arc::new(|_| {}), Duration::from_millis(500));
        guard.runner.mount_resolver = Some(fake_resolver);

        let mount_path = Path::new("/tmp/eostage-ntfs/mounts/sar_50tb");
        let host_path = Path::new("/tmp/eostage-ntfs/temp");
        let z_dir_a = Path::new("/tmp/eostage-shared-z/dir-a");
        let z_dir_b = Path::new("/tmp/eostage-shared-z/dir-b");

        // Fast-path before resolution returns the distinct lexical paths with zero syscalls.
        assert_eq!(guard.runner.lookup_probe_key(mount_path), mount_path);
        assert_eq!(guard.runner.lookup_probe_key(host_path), host_path);

        for root in [mount_path, host_path, z_dir_a, z_dir_b] {
            assert!(matches!(
                guard.cached_verdict("t", root, Instant::now()),
                CachedDiskVerdict::Pending
            ));
        }
        assert!(guard.refresh_wanted_until(&AtomicBool::new(false)));

        // After worker-thread resolution: NTFS mount point stays distinct from host C:\.
        assert_eq!(
            guard.runner.lookup_probe_key(mount_path),
            PathBuf::from(r"C:\mounts\sar_50tb")
        );
        assert_eq!(
            guard.runner.lookup_probe_key(host_path),
            PathBuf::from(r"C:\")
        );
        // Same-volume Z:\ subdirs now share the single `Z:\` key!
        assert_eq!(
            guard.runner.lookup_probe_key(z_dir_a),
            PathBuf::from(r"Z:\")
        );
        assert_eq!(
            guard.runner.lookup_probe_key(z_dir_b),
            PathBuf::from(r"Z:\")
        );

        // Next pass probes Z:\ only ONCE and fans out the low-space verdict to both dirs.
        probe.calls.store(0, Ordering::SeqCst);
        guard.begin_iteration();
        guard.wanted.insert(z_dir_a.to_path_buf());
        guard.wanted.insert(z_dir_b.to_path_buf());
        assert!(guard.refresh_wanted_until(&AtomicBool::new(false)));
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        let now = Instant::now();
        assert!(matches!(
            guard.cached_verdict("t1", z_dir_a, now),
            CachedDiskVerdict::Low(_)
        ));
        assert!(matches!(
            guard.cached_verdict("t2", z_dir_b, now),
            CachedDiskVerdict::Low(_)
        ));
    }

    #[test]
    fn offline_wedged_mount_resolver_never_blocks_fast_path_or_resume() {
        fn wedged_resolver(_path: &Path) -> Option<PathBuf> {
            thread::sleep(Duration::from_secs(5));
            Some(PathBuf::from(r"Z:\"))
        }

        let probe = Arc::new(CountingProbe {
            calls: AtomicUsize::new(0),
            space: Some(VolumeSpace {
                free_bytes: 10 << 30,
                total_bytes: 20 << 30,
            }),
        });
        let runner = isolated_runner(wedged_resolver);
        let path = Path::new("/tmp/eostage-offline-z-mount/sub");

        // Fast-path lookup is pure lexical + HashMap: instant, zero syscalls.
        let lookup_start = Instant::now();
        assert_eq!(runner.lookup_probe_key(path), path);
        assert!(lookup_start.elapsed() < Duration::from_millis(20));

        // Bounded measure times out cleanly inside the worker without hanging.
        let start = Instant::now();
        let outcome = runner.measure(
            probe.clone(),
            path,
            Duration::from_millis(100),
            &AtomicBool::new(false),
        );
        assert_eq!(outcome, BoundedProbeOutcome::TimedOut);
        assert!(start.elapsed() < Duration::from_millis(500));

        // Follow-up measure hits timeout negative cache immediately.
        let retry_start = Instant::now();
        let retry_outcome = runner.measure(
            probe,
            path,
            Duration::from_millis(100),
            &AtomicBool::new(false),
        );
        assert_eq!(retry_outcome, BoundedProbeOutcome::TimedOut);
        assert!(retry_start.elapsed() < Duration::from_millis(20));
    }

    #[test]
    fn fast_mount_resolve_with_hung_io_keeps_same_slot_and_negative_cache() {
        struct HungProbe {
            calls: AtomicUsize,
            release: Arc<(Mutex<bool>, Condvar)>,
        }
        impl FreeSpaceProbe for HungProbe {
            fn volume_space(&self, _path: &Path) -> Option<VolumeSpace> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let (m, cv) = &*self.release;
                let mut done = m.lock().unwrap();
                while !*done {
                    done = cv.wait(done).unwrap();
                }
                Some(VolumeSpace {
                    free_bytes: 10 << 30,
                    total_bytes: 20 << 30,
                })
            }
        }
        fn fast_z_resolver(_path: &Path) -> Option<PathBuf> {
            Some(PathBuf::from(r"Z:\"))
        }

        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let probe = Arc::new(HungProbe {
            calls: AtomicUsize::new(0),
            release: Arc::clone(&release),
        });
        let runner = isolated_runner(fast_z_resolver);
        let path = Path::new("/tmp/eostage-split-slot/dir-a");

        // First call resolves Z:\ quickly inside worker, then hangs on volume_space.
        assert_eq!(
            runner.measure(
                probe.clone(),
                path,
                Duration::from_millis(100),
                &AtomicBool::new(false),
            ),
            BoundedProbeOutcome::TimedOut
        );
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        // Must NOT publish Z:\ before volume_space finishes, preserving slot identity.
        assert_eq!(runner.lookup_probe_key(path), path);

        // Second call must hit the exact same lexical slot's negative cache immediately.
        let retry_start = Instant::now();
        assert_eq!(
            runner.measure(
                probe.clone(),
                path,
                Duration::from_millis(100),
                &AtomicBool::new(false),
            ),
            BoundedProbeOutcome::TimedOut
        );
        assert!(retry_start.elapsed() < Duration::from_millis(20));
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);

        // Release blocked worker and verify Z:\ is published once volume_space completes.
        {
            let (m, cv) = &*release;
            *m.lock().unwrap() = true;
            cv.notify_all();
        }
        let wait_deadline = Instant::now() + Duration::from_secs(1);
        while runner.lookup_probe_key(path) != Path::new(r"Z:\") && Instant::now() < wait_deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(runner.lookup_probe_key(path), PathBuf::from(r"Z:\"));
    }

    #[test]
    fn cold_paths_respect_max_concurrent_inflight_probe_cap() {
        struct HungProbe {
            calls: AtomicUsize,
            release: Arc<(Mutex<bool>, Condvar)>,
        }
        impl FreeSpaceProbe for HungProbe {
            fn volume_space(&self, _path: &Path) -> Option<VolumeSpace> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let (m, cv) = &*self.release;
                let mut done = m.lock().unwrap();
                while !*done {
                    done = cv.wait(done).unwrap();
                }
                Some(VolumeSpace {
                    free_bytes: 10 << 30,
                    total_bytes: 20 << 30,
                })
            }
        }

        // Two independent runners sharing one permit pool (mirroring Resume +
        // Coordinator / rebuilt scheduler sharing the process-wide pool).
        let shared_pool = Arc::new(AtomicUsize::new(0));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let probe = Arc::new(HungProbe {
            calls: AtomicUsize::new(0),
            release: Arc::clone(&release),
        });
        let mut guard = CoordinatorDiskGuard::new_with_timeout(
            probe.clone(),
            Arc::new(|_| {}),
            Duration::from_millis(120),
        );
        guard.runner.inflight_probes = Arc::clone(&shared_pool);
        let second_runner = SingleFlightFreeSpaceRunner {
            inflight_probes: Arc::clone(&shared_pool),
            ..SingleFlightFreeSpaceRunner::default()
        };
        for i in 0..16 {
            let root = PathBuf::from(format!("/tmp/eostage-cap-test/dir-{i}"));
            assert!(matches!(
                guard.cached_verdict("t", &root, Instant::now()),
                CachedDiskVerdict::Pending
            ));
        }

        let start = Instant::now();
        assert!(guard.refresh_wanted_until(&AtomicBool::new(false)));
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "bounded refresh exceeded deadline ({elapsed:?})"
        );
        let spawned = probe.calls.load(Ordering::SeqCst);
        assert_eq!(spawned, MAX_CONCURRENT_INFLIGHT_PROBES);

        // Second runner sharing the same pool must fail open without spawning
        // past the shared cap while all 8 permits are still held.
        let overflow_outcome = second_runner.measure(
            probe.clone(),
            Path::new("/tmp/eostage-cap-test/dir-overflow"),
            Duration::from_millis(120),
            &AtomicBool::new(false),
        );
        assert_eq!(overflow_outcome, BoundedProbeOutcome::Completed(None));
        assert_eq!(
            probe.calls.load(Ordering::SeqCst),
            MAX_CONCURRENT_INFLIGHT_PROBES
        );

        // Release blocked threads, wait for permits to return, and verify reuse.
        {
            let (m, cv) = &*release;
            *m.lock().unwrap() = true;
            cv.notify_all();
        }
        let wait_deadline = Instant::now() + Duration::from_secs(1);
        while shared_pool.load(Ordering::Acquire) != 0 && Instant::now() < wait_deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(shared_pool.load(Ordering::Acquire), 0);

        let fast_probe = Arc::new(CountingProbe {
            calls: AtomicUsize::new(0),
            space: Some(VolumeSpace {
                free_bytes: 10 << 30,
                total_bytes: 20 << 30,
            }),
        });
        let reused_outcome = second_runner.measure(
            fast_probe.clone(),
            Path::new("/tmp/eostage-cap-test/dir-after-release"),
            Duration::from_millis(200),
            &AtomicBool::new(false),
        );
        assert_eq!(
            reused_outcome,
            BoundedProbeOutcome::Completed(Some(VolumeSpace {
                free_bytes: 10 << 30,
                total_bytes: 20 << 30,
            }))
        );
        assert_eq!(fast_probe.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn failed_volume_space_skips_mount_root_resolution() {
        struct RecordingProbe {
            space_calls: AtomicUsize,
            mount_calls: AtomicUsize,
            space: Option<VolumeSpace>,
        }
        impl FreeSpaceProbe for RecordingProbe {
            fn volume_space(&self, _path: &Path) -> Option<VolumeSpace> {
                self.space_calls.fetch_add(1, Ordering::SeqCst);
                self.space
            }
            fn resolve_mount_root(&self, _path: &Path) -> Option<PathBuf> {
                self.mount_calls.fetch_add(1, Ordering::SeqCst);
                Some(PathBuf::from(r"Z:\"))
            }
        }

        let runner = SingleFlightFreeSpaceRunner {
            inflight_probes: Arc::new(AtomicUsize::new(0)),
            ..SingleFlightFreeSpaceRunner::default()
        };
        let unknown_probe = Arc::new(RecordingProbe {
            space_calls: AtomicUsize::new(0),
            mount_calls: AtomicUsize::new(0),
            space: None,
        });
        assert_eq!(
            runner.measure(
                unknown_probe.clone(),
                Path::new(r"\\server\share"),
                Duration::from_millis(200),
                &AtomicBool::new(false),
            ),
            BoundedProbeOutcome::Completed(None)
        );
        assert_eq!(unknown_probe.space_calls.load(Ordering::SeqCst), 1);
        assert_eq!(unknown_probe.mount_calls.load(Ordering::SeqCst), 0);

        let ok_probe = Arc::new(RecordingProbe {
            space_calls: AtomicUsize::new(0),
            mount_calls: AtomicUsize::new(0),
            space: Some(VolumeSpace {
                free_bytes: 10 << 30,
                total_bytes: 20 << 30,
            }),
        });
        assert!(matches!(
            runner.measure(
                ok_probe.clone(),
                Path::new(r"\\server\share"),
                Duration::from_millis(200),
                &AtomicBool::new(false),
            ),
            BoundedProbeOutcome::Completed(Some(_))
        ));
        assert_eq!(ok_probe.space_calls.load(Ordering::SeqCst), 1);
        assert_eq!(ok_probe.mount_calls.load(Ordering::SeqCst), 1);
    }
}
