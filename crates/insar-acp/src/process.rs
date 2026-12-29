//! Cross-platform ACP child process-tree isolation and deterministic cleanup.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
#[cfg(unix)]
use std::time::Duration;

use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
#[cfg(unix)]
use tokio::time::timeout;

use crate::{AcpError, AcpResult};

pub const GRACEFUL_SHUTDOWN_MS: u64 = 1_500;

#[derive(Debug, Clone)]
pub struct AcpProcessSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub path_override: Option<OsString>,
}

impl AcpProcessSpec {
    pub fn new(program: impl Into<PathBuf>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
            cwd: None,
            env: Vec::new(),
            path_override: None,
        }
    }
}

#[cfg(unix)]
fn safe_killpg(pgid: i32, sig: libc::c_int) {
    if pgid > 1 && pgid != unsafe { libc::getpgrp() } {
        unsafe {
            libc::kill(-(pgid as libc::pid_t), sig);
        }
    }
}

#[cfg(windows)]
struct WindowsJobGuard(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
unsafe impl Send for WindowsJobGuard {}
#[cfg(windows)]
unsafe impl Sync for WindowsJobGuard {}

#[cfg(windows)]
impl WindowsJobGuard {
    fn assign(child: &Child) -> AcpResult<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let proc_h = child
            .raw_handle()
            .ok_or_else(|| AcpError::ProcessTree("no handle".into()))?;
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(AcpError::ProcessTree("CreateJobObjectW failed".into()));
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let sz = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                sz,
            ) == 0
                || AssignProcessToJobObject(job, proc_h as HANDLE) == 0
            {
                CloseHandle(job);
                return Err(AcpError::ProcessTree("Job Object setup failed".into()));
            }
            Ok(Self(job))
        }
    }

    fn terminate(&self) {
        if !self.0.is_null() {
            unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsJobGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        }
    }
}

#[cfg(windows)]
use std::sync::Arc;

#[derive(Clone)]
pub struct AcpKillHandle {
    #[cfg(unix)]
    pgid: Option<i32>,
    #[cfg(windows)]
    win_job: Option<Arc<WindowsJobGuard>>,
}

impl AcpKillHandle {
    /// Synchronously terminates the child process tree (Unix process group or
    /// Windows Job Object). Safe to invoke from synchronous shutdown hooks
    /// without acquiring any async lock.
    pub fn kill_process_tree_sync(&self) {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            safe_killpg(pgid, libc::SIGKILL);
        }
        #[cfg(windows)]
        if let Some(job) = self.win_job.as_ref() {
            job.terminate();
        }
    }
}

pub struct AcpChildGuard {
    child: Child,
    #[cfg(unix)]
    pgid: Option<i32>,
    #[cfg(windows)]
    win_job: Option<Arc<WindowsJobGuard>>,
    reaped: bool,
}

impl AcpChildGuard {
    pub fn kill_handle(&self) -> AcpKillHandle {
        AcpKillHandle {
            #[cfg(unix)]
            pgid: self.pgid,
            #[cfg(windows)]
            win_job: self.win_job.clone(),
        }
    }

    pub fn take_stdio(&mut self) -> AcpResult<(ChildStdin, ChildStdout, ChildStderr)> {
        let e = |s: &str| AcpError::ProcessTree(format!("child {s} unavailable"));
        Ok((
            self.child.stdin.take().ok_or_else(|| e("stdin"))?,
            self.child.stdout.take().ok_or_else(|| e("stdout"))?,
            self.child.stderr.take().ok_or_else(|| e("stderr"))?,
        ))
    }

    pub async fn wait_status(&mut self) -> AcpResult<std::process::ExitStatus> {
        let status = self.child.wait().await?;
        self.reaped = true;
        Ok(status)
    }

    /// Synchronously force-kills the child process tree and attempts a
    /// non-blocking reap.
    pub fn terminate_immediately(&mut self) {
        if self.reaped {
            return;
        }
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            safe_killpg(pgid, libc::SIGKILL);
        }
        #[cfg(windows)]
        if let Some(job) = self.win_job.as_ref() {
            job.terminate();
        }
        let _ = self.child.start_kill();
        let _ = self.child.try_wait();
        self.reaped = true;
    }

    pub async fn terminate_gracefully(&mut self) {
        if self.reaped {
            return;
        }
        #[cfg(unix)]
        {
            if let Some(pgid) = self.pgid {
                safe_killpg(pgid, libc::SIGTERM);
            }
            if timeout(
                Duration::from_millis(GRACEFUL_SHUTDOWN_MS),
                self.child.wait(),
            )
            .await
            .is_err()
            {
                if let Some(pgid) = self.pgid {
                    safe_killpg(pgid, libc::SIGKILL);
                }
                let _ = self.child.kill().await;
                let _ = self.child.wait().await;
            } else if let Some(pgid) = self.pgid {
                safe_killpg(pgid, libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        {
            if let Some(job) = self.win_job.as_ref() {
                job.terminate();
            }
            let _ = self.child.kill().await;
            let _ = self.child.wait().await;
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = self.child.kill().await;
            let _ = self.child.wait().await;
        }
        self.reaped = true;
    }
}

impl Drop for AcpChildGuard {
    fn drop(&mut self) {
        self.terminate_immediately();
    }
}

pub fn spawn_acp_process(spec: &AcpProcessSpec) -> AcpResult<AcpChildGuard> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = spec.cwd.as_ref() {
        cmd.current_dir(cwd);
    }
    if let Some(path) = spec.path_override.as_ref() {
        cmd.env("PATH", path);
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    #[cfg(windows)]
    let mut child = cmd.spawn()?;
    #[cfg(not(windows))]
    let child = cmd.spawn()?;

    #[cfg(unix)]
    let pgid = child
        .id()
        .and_then(|p| i32::try_from(p).ok())
        .filter(|&p| p > 1 && p != unsafe { libc::getpgrp() });
    #[cfg(windows)]
    let win_job = match WindowsJobGuard::assign(&child) {
        Ok(job) => Some(Arc::new(job)),
        Err(err) => {
            let _ = child.start_kill();
            let _ = child.try_wait();
            return Err(err);
        }
    };
    Ok(AcpChildGuard {
        child,
        #[cfg(unix)]
        pgid,
        #[cfg(windows)]
        win_job,
        reaped: false,
    })
}
