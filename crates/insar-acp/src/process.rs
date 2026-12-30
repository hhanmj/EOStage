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

#[cfg(any(target_os = "linux", test))]
const ACP_APPIMAGE_SCRUB_REMOVE_KEYS: &[&str] = &[
    "GDK_BACKEND",
    "GTK_THEME",
    "GTK_PATH",
    "GTK_EXE_PREFIX",
    "GTK_DATA_PREFIX",
    "GTK_IM_MODULE_FILE",
    "GDK_PIXBUF_MODULE_FILE",
    "GDK_PIXBUF_MODULEDIR",
    "GI_TYPELIB_PATH",
    "GIO_EXTRA_MODULES",
    "GSETTINGS_SCHEMA_DIR",
    "GST_PLUGIN_SYSTEM_PATH",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
    "QT_PLUGIN_PATH",
    "PYTHONHOME",
    "PYTHONPATH",
    "PERLLIB",
];

#[cfg(any(target_os = "linux", test))]
fn compute_acp_appimage_env_scrub(
    env: &std::collections::BTreeMap<String, String>,
) -> (Vec<String>, Vec<(String, String)>) {
    let has_appimage = env
        .get("APPIMAGE")
        .is_some_and(|value| !value.trim().is_empty());
    let appdir = env
        .get("APPDIR")
        .map(|value| value.trim().trim_end_matches('/'))
        .filter(|value| !value.is_empty());
    if !has_appimage && appdir.is_none() {
        return (Vec::new(), Vec::new());
    }
    let mut remove_keys: Vec<String> = ACP_APPIMAGE_SCRUB_REMOVE_KEYS
        .iter()
        .map(|k| (*k).to_string())
        .collect();
    let mut set_vars = Vec::new();
    if let Some(appdir_prefix) = appdir {
        for key in ["LD_LIBRARY_PATH", "XDG_DATA_DIRS", "PATH"] {
            if let Some(raw) = env.get(key) {
                let mut kept = Vec::new();
                let mut stripped = false;
                for seg in raw.split(':') {
                    if seg.is_empty() {
                        continue;
                    }
                    let norm = seg.trim_end_matches('/');
                    if norm == appdir_prefix
                        || norm
                            .strip_prefix(appdir_prefix)
                            .is_some_and(|rest| rest.starts_with('/'))
                    {
                        stripped = true;
                    } else {
                        kept.push(seg);
                    }
                }
                if stripped {
                    if kept.is_empty() {
                        remove_keys.push(key.to_string());
                    } else {
                        set_vars.push((key.to_string(), kept.join(":")));
                    }
                }
            }
        }
    }
    (remove_keys, set_vars)
}

#[cfg(target_os = "linux")]
fn scrub_linux_appimage_env_tokio(cmd: &mut Command) {
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let (remove_keys, set_vars) = compute_acp_appimage_env_scrub(&env);
    for key in remove_keys {
        cmd.env_remove(key);
    }
    for (key, value) in set_vars {
        cmd.env(key, value);
    }
}

pub fn spawn_acp_process(spec: &AcpProcessSpec) -> AcpResult<AcpChildGuard> {
    let mut cmd = Command::new(&spec.program);
    #[cfg(target_os = "linux")]
    scrub_linux_appimage_env_tokio(&mut cmd);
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

#[cfg(test)]
mod appimage_scrub_tests {
    use super::compute_acp_appimage_env_scrub;
    use std::collections::BTreeMap;

    #[test]
    fn acp_appimage_scrub_strips_appdir_and_leaves_clean_host_untouched() {
        let mut clean = BTreeMap::new();
        clean.insert("LD_LIBRARY_PATH".to_string(), "/usr/local/lib".to_string());
        let (rem_clean, set_clean) = compute_acp_appimage_env_scrub(&clean);
        assert!(rem_clean.is_empty());
        assert!(set_clean.is_empty());

        let mut env = BTreeMap::new();
        env.insert("APPIMAGE".to_string(), "/opt/EOStage.AppImage".to_string());
        env.insert("APPDIR".to_string(), "/tmp/.mount_EOStag99".to_string());
        env.insert(
            "LD_LIBRARY_PATH".to_string(),
            "/tmp/.mount_EOStag99/usr/lib:/usr/local/lib".to_string(),
        );
        env.insert(
            "PATH".to_string(),
            "/tmp/.mount_EOStag99/usr/bin:/usr/local/bin:/usr/bin".to_string(),
        );
        env.insert("GDK_BACKEND".to_string(), "x11".to_string());
        env.insert(
            "PYTHONPATH".to_string(),
            "/tmp/.mount_EOStag99/usr/share/pyshared".to_string(),
        );

        let (rem, set) = compute_acp_appimage_env_scrub(&env);
        assert!(rem.iter().any(|k| k == "GDK_BACKEND"));
        assert!(rem.iter().any(|k| k == "GTK_THEME"));
        assert!(rem.iter().any(|k| k == "PYTHONPATH"));
        assert_eq!(
            set,
            vec![
                ("LD_LIBRARY_PATH".to_string(), "/usr/local/lib".to_string()),
                ("PATH".to_string(), "/usr/local/bin:/usr/bin".to_string()),
            ]
        );
    }
}
