//! Cross-platform OS process-tree guard for external scientific runners
//! (MintPy, GDAL CLI, external unwrap tools).
//!
//! - Unix: spawns child in its own process group (`process_group(0)`) and signals
//!   `-pgid` (SIGTERM -> grace -> SIGKILL) on cancellation, timeout, or drop.
//! - Windows: launches with `CREATE_NO_WINDOW`, assigns child to an anonymous
//!   Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, and reads
//!   `PeakJobMemoryUsed` on completion.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

type LineCallback = Arc<dyn Fn(&str) + Send + Sync>;

const MAX_CAPTURED_STREAM_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessTreeOutcome {
    pub status_code: Option<i32>,
    pub cancelled: bool,
    pub timed_out: bool,
    pub peak_memory_bytes: Option<u64>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Thread-safe handle allowing asynchronous cancellation or app-shutdown
/// termination of the active process tree without polling races.
#[derive(Clone, Default)]
pub struct ProcessTreeController {
    cancel_flag: Arc<AtomicBool>,
    inner: Arc<Mutex<Option<ProcessTreeTarget>>>,
}

#[derive(Clone)]
enum ProcessTreeTarget {
    #[cfg(unix)]
    UnixPgid(i32),
    #[cfg(windows)]
    WindowsJob(usize),
    #[cfg(not(any(unix, windows)))]
    Unsupported,
}

impl ProcessTreeController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_flag)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::SeqCst)
    }

    pub fn terminate_now(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(target) = guard.as_ref() {
            terminate_target(target, true);
        }
    }

    fn set_target(&self, target: Option<ProcessTreeTarget>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = target;
    }
}

fn terminate_target(target: &ProcessTreeTarget, immediate_hard: bool) {
    match target {
        #[cfg(unix)]
        ProcessTreeTarget::UnixPgid(pgid) => {
            if *pgid > 0 {
                // SAFETY: `pgid` was validated `> 0` and spawned with `process_group(0)`
                // so `-pgid` targets only the child process group, never pid 0 or self.
                unsafe {
                    libc::kill(-(*pgid as libc::pid_t), libc::SIGTERM);
                }
                if immediate_hard {
                    thread::sleep(Duration::from_millis(120));
                    unsafe {
                        libc::kill(-(*pgid as libc::pid_t), libc::SIGKILL);
                    }
                }
            }
        }
        #[cfg(windows)]
        ProcessTreeTarget::WindowsJob(raw_job) => {
            use windows_sys::Win32::Foundation::HANDLE;
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            let _ = immediate_hard;
            if *raw_job != 0 {
                // SAFETY: `raw_job` is an active Job Object handle while held under Target.
                unsafe {
                    TerminateJobObject(*raw_job as HANDLE, 1);
                }
            }
        }
        #[cfg(not(any(unix, windows)))]
        ProcessTreeTarget::Unsupported => {
            let _ = immediate_hard;
        }
    }
}

#[cfg(unix)]
fn configure_platform_command(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(windows)]
fn configure_platform_command(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(any(unix, windows)))]
fn configure_platform_command(_cmd: &mut Command) {}

#[cfg(windows)]
struct WindowsJobGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl WindowsJobGuard {
    fn create_and_assign(child: &Child) -> Result<Self, String> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err("CreateJobObjectW failed".to_owned());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return Err("SetInformationJobObject failed".to_owned());
            }
            let proc_handle = child.as_raw_handle() as HANDLE;
            if AssignProcessToJobObject(job, proc_handle) == 0 {
                CloseHandle(job);
                return Err("AssignProcessToJobObject failed".to_owned());
            }
            Ok(Self { handle: job })
        }
    }

    fn peak_memory_bytes(&self) -> Option<u64> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectExtendedLimitInformation, QueryInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        };
        unsafe {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            let mut ret_len = 0u32;
            let ok = QueryInformationJobObject(
                self.handle,
                JobObjectExtendedLimitInformation,
                (&mut info as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                &mut ret_len,
            );
            if ok != 0 && info.PeakJobMemoryUsed > 0 {
                Some(info.PeakJobMemoryUsed as u64)
            } else {
                None
            }
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsJobGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

fn read_stream_bounded<R: Read>(stream: R, on_line: Option<LineCallback>) -> Vec<u8> {
    let mut reader = BufReader::new(stream);
    let mut collected = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if collected.len() < MAX_CAPTURED_STREAM_BYTES {
                    let take = (MAX_CAPTURED_STREAM_BYTES - collected.len()).min(line.len());
                    collected.extend_from_slice(&line.as_bytes()[..take]);
                }
                if let Some(cb) = on_line.as_ref() {
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if !trimmed.is_empty() {
                        cb(trimmed);
                    }
                }
            }
            Err(_) => break,
        }
    }
    collected
}

/// Executes `command` inside an OS-managed process tree with streaming output
/// callbacks, timeout enforcement, and immediate process-tree termination on
/// cancel or controller trigger.
pub fn run_command_in_process_tree(
    command: &mut Command,
    controller: &ProcessTreeController,
    timeout: Duration,
    on_line: Option<LineCallback>,
) -> Result<ProcessTreeOutcome, String> {
    configure_platform_command(command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child: Child = command
        .spawn()
        .map_err(|e| format!("启动外部处理子进程失败: {e}"))?;

    #[cfg(windows)]
    let win_job = match WindowsJobGuard::create_and_assign(&child) {
        Ok(job) => Some(job),
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
    };

    #[cfg(unix)]
    let target = {
        let raw_pid = child.id();
        if raw_pid > 0 && raw_pid <= i32::MAX as u32 {
            ProcessTreeTarget::UnixPgid(raw_pid as i32)
        } else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("非法子进程 PID，拒绝登记进程组".to_owned());
        }
    };

    #[cfg(windows)]
    let target = ProcessTreeTarget::WindowsJob(win_job.as_ref().map_or(0, |j| j.handle as usize));

    #[cfg(not(any(unix, windows)))]
    let target = ProcessTreeTarget::Unsupported;

    controller.set_target(Some(target.clone()));

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let cb_out = on_line.clone();
    let cb_err = on_line;
    let out_handle = stdout_pipe.map(|p| thread::spawn(move || read_stream_bounded(p, cb_out)));
    let err_handle = stderr_pipe.map(|p| thread::spawn(move || read_stream_bounded(p, cb_err)));

    let started = Instant::now();
    let mut cancelled = false;
    let mut timed_out = false;
    let mut exit_code: Option<i32> = None;

    loop {
        if controller.is_cancelled() {
            cancelled = true;
            terminate_target(&target, false);
            let _ = child.kill();
            if let Ok(st) = child.wait() {
                exit_code = st.code();
            }
            #[cfg(unix)]
            terminate_target(&target, true);
            break;
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            terminate_target(&target, false);
            let _ = child.kill();
            if let Ok(st) = child.wait() {
                exit_code = st.code();
            }
            #[cfg(unix)]
            terminate_target(&target, true);
            break;
        }
        match child.try_wait() {
            Ok(Some(st)) => {
                exit_code = st.code();
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(30)),
            Err(e) => {
                controller.set_target(None);
                return Err(format!("轮询处理子进程状态失败: {e}"));
            }
        }
    }

    // Ensure no orphaned descendants outlive a normally exited parent on Unix
    #[cfg(unix)]
    if !cancelled && !timed_out {
        terminate_target(&target, true);
    }

    controller.set_target(None);

    #[cfg(windows)]
    let peak_memory_bytes = win_job
        .as_ref()
        .and_then(WindowsJobGuard::peak_memory_bytes);
    #[cfg(not(windows))]
    let peak_memory_bytes = None;

    let stdout = out_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = err_handle.and_then(|h| h.join().ok()).unwrap_or_default();

    Ok(ProcessTreeOutcome {
        status_code: exit_code,
        cancelled,
        timed_out,
        peak_memory_bytes,
        stdout,
        stderr,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn cancelling_process_tree_kills_descendants_without_orphans() {
        let marker =
            std::env::temp_dir().join(format!("eostage-proctree-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&marker);

        let script = format!(
            "import subprocess, time, pathlib\n\
             p = subprocess.Popen(['/bin/sleep', '60'])\n\
             pathlib.Path(r'{}').write_text(str(p.pid))\n\
             print('SPAWNED', flush=True)\n\
             time.sleep(60)\n",
            marker.display()
        );
        let python = if std::path::Path::new("/usr/bin/python3").exists() {
            "/usr/bin/python3"
        } else {
            "python3"
        };
        let mut cmd = Command::new(python);
        cmd.args(["-c", &script]);

        let ctrl = ProcessTreeController::new();
        let ctrl_bg = ctrl.clone();
        let saw_spawned = Arc::new(AtomicBool::new(false));
        let saw_spawned_cb = Arc::clone(&saw_spawned);

        let killer = thread::spawn(move || {
            for _ in 0..100 {
                if saw_spawned.load(Ordering::SeqCst) {
                    ctrl_bg.terminate_now();
                    return;
                }
                thread::sleep(Duration::from_millis(25));
            }
        });

        let cb: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |line| {
            if line.contains("SPAWNED") {
                saw_spawned_cb.store(true, Ordering::SeqCst);
            }
        });

        let res = run_command_in_process_tree(&mut cmd, &ctrl, Duration::from_secs(10), Some(cb))
            .expect("process tree run");
        let _ = killer.join();
        assert!(res.cancelled, "expected cancelled=true");

        let child_pid: i32 = std::fs::read_to_string(&marker)
            .expect("child pid recorded")
            .trim()
            .parse()
            .expect("valid child pid");
        let _ = std::fs::remove_file(&marker);

        // Give kernel a brief moment to reap the signaled grandchild
        let mut alive = true;
        for _ in 0..20 {
            let rc = unsafe { libc::kill(child_pid as libc::pid_t, 0) };
            if rc != 0 {
                alive = false;
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert!(
            !alive,
            "descendant pid {child_pid} survived process tree cancellation"
        );
    }
}
