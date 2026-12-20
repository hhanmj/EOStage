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

/// Pure cross-platform normalizer for Windows volume keys: strips `\\?\`
/// verbatim prefixes, canonicalizes `\\?\UNC\server\share\...` to lowercase
/// `\\server\share`, converts `/` to `\`, and uppercases drive letters
/// (`z:/dir` -> `Z:\`).
#[cfg(any(windows, test))]
pub(crate) fn normalize_windows_volume_key_fallback(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    let normalized = trimmed.replace('/', "\\");
    if let Some(rest) = normalized
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| normalized.strip_prefix(r"\\?\unc\"))
    {
        let mut parts = rest.split('\\').filter(|p| !p.is_empty());
        if let (Some(server), Some(share)) = (parts.next(), parts.next()) {
            return PathBuf::from(format!(
                r"\\{}\{}",
                server.to_ascii_lowercase(),
                share.to_ascii_lowercase()
            ));
        }
    }
    let without_verbatim = normalized.strip_prefix(r"\\?\").unwrap_or(&normalized);
    if let Some(rest) = without_verbatim.strip_prefix(r"\\") {
        let mut parts = rest.split('\\').filter(|p| !p.is_empty());
        if let (Some(server), Some(share)) = (parts.next(), parts.next()) {
            return PathBuf::from(format!(
                r"\\{}\{}",
                server.to_ascii_lowercase(),
                share.to_ascii_lowercase()
            ));
        }
    }
    let bytes = without_verbatim.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_uppercase();
        return PathBuf::from(format!(r"{drive}:\"));
    }
    PathBuf::from(without_verbatim)
}

#[cfg(windows)]
fn windows_volume_path_name(directory: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;

    let wide = directory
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
    Some(normalize_windows_volume_key_fallback(
        &resolved.to_string_lossy(),
    ))
}

/// Canonical key for single-flight deduplication of volume probes. On Windows,
/// resolves NTFS directory mount points and DFS targets to their real volume
/// mount root via `GetVolumePathNameW` (falling back to normalized uppercase
/// drive letter / lowercase UNC root with `\\?\` stripped) so paths on the same
/// volume always share one probe slot and mount points never alias their host drive.
pub fn volume_probe_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        for ancestor in path.ancestors() {
            if ancestor.as_os_str().is_empty() {
                continue;
            }
            if ancestor.exists() {
                if let Some(root) = windows_volume_path_name(ancestor) {
                    return root;
                }
                break;
            }
        }
        return normalize_windows_volume_key_fallback(&path.to_string_lossy());
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Default negative-cache window after a single-flight probe times out so
/// repeated user clicks or optimistic-lock retries do not stack full `2s` waits.
pub const DEFAULT_TIMEOUT_BACKOFF_FOR: Duration = Duration::from_secs(30);

/// Runs at most one background free-space probe thread per volume key. Calls
/// that exceed `timeout` return `TimedOut` while leaving the single in-flight
/// thread marked running and recording a short timeout negative cache, so a
/// wedged SMB/network mount can never spawn unbounded threads or stall retries.
pub struct SingleFlightFreeSpaceRunner {
    slots: Mutex<HashMap<PathBuf, Arc<InFlightVolumeProbe>>>,
    timeout_backoff: Duration,
}

impl Default for SingleFlightFreeSpaceRunner {
    fn default() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            timeout_backoff: DEFAULT_TIMEOUT_BACKOFF_FOR,
        }
    }
}

impl SingleFlightFreeSpaceRunner {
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
            state.running = true;
            state.generation = state.generation.wrapping_add(1);
            let generation = state.generation;
            let worker_slot = Arc::clone(&slot);
            let worker_path = path.to_path_buf();
            let spawned = thread::Builder::new()
                .name("insar-disk-probe".to_owned())
                .spawn(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        probe.volume_space(&worker_path)
                    }))
                    .ok()
                    .flatten();
                    let mut state = worker_slot
                        .state
                        .lock()
                        .unwrap_or_else(|err| err.into_inner());
                    if state.generation == generation {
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
        let key = volume_probe_key(path);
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
    key_fn: fn(&Path) -> PathBuf,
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
            key_fn: volume_probe_key,
        }
    }

    #[cfg(test)]
    fn probe_key(&self, path: &Path) -> PathBuf {
        (self.key_fn)(path)
    }

    #[cfg(not(test))]
    fn probe_key(&self, path: &Path) -> PathBuf {
        volume_probe_key(path)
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
        let mut guard = CoordinatorDiskGuard::new_with_timeout(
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
        let mut guard = CoordinatorDiskGuard::new_with_timeout(
            probe.clone(),
            Arc::new(|_| {}),
            Duration::from_millis(600),
        );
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
        let mut guard = CoordinatorDiskGuard::new_with_timeout(
            probe.clone(),
            Arc::new(|_| {}),
            Duration::from_millis(500),
        );
        guard.key_fn = shared_volume_key;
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
        let mut guard = CoordinatorDiskGuard::new_with_timeout(
            probe.clone(),
            Arc::new(|_| {}),
            Duration::from_millis(200),
        );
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
            normalize_windows_volume_key_fallback(r"\\?\z:\Student\data"),
            PathBuf::from(r"Z:\")
        );
        assert_eq!(
            normalize_windows_volume_key_fallback("z:/other/dir"),
            PathBuf::from(r"Z:\")
        );
        assert_eq!(
            normalize_windows_volume_key_fallback(r"Z:\root"),
            PathBuf::from(r"Z:\")
        );
        assert_eq!(
            normalize_windows_volume_key_fallback(r"\\?\UNC\FileServer\ShareA\sub\dir"),
            PathBuf::from(r"\\fileserver\sharea")
        );
        assert_eq!(
            normalize_windows_volume_key_fallback(r"\\FILESERVER\SHAREA\other"),
            PathBuf::from(r"\\fileserver\sharea")
        );
    }
}
