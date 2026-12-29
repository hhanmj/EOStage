//! Local ACP v1 stdio client, process-tree guard, permission bridge, and CLI discovery.

pub mod adapters;
pub mod client;
pub mod discovery;
pub mod installer;
pub mod permission_bridge;
pub mod process;
pub mod protocol;
pub mod transport;

use std::path::{Path, PathBuf};

use serde_json::Value;
use thiserror::Error;

pub use adapters::*;
pub use client::*;
pub use discovery::*;
pub use installer::*;
pub use permission_bridge::*;
pub use process::*;
pub use protocol::*;
pub use transport::*;

pub type AcpResult<T> = Result<T, AcpError>;

/// Strips Windows extended-length verbatim path prefixes (`\\?\C:\...`,
/// `\\?\UNC\server\share`, case-insensitively) returned by `std::fs::canonicalize`
/// so external child processes and ACP wire payloads receive standard paths.
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(after_verbatim) = s.strip_prefix(r"\\?\") {
        if after_verbatim
            .as_bytes()
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(br"unc\"))
        {
            return PathBuf::from(format!(r"\\{}", &after_verbatim[4..]));
        }
        return PathBuf::from(after_verbatim);
    }
    path.to_path_buf()
}

#[derive(Debug, Error)]
pub enum AcpError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("ACP frame {actual} exceeds {limit} bytes")]
    FrameTooLarge { limit: usize, actual: usize },
    #[error("ACP RPC error {code}: {message}")]
    Rpc {
        code: i32,
        message: String,
        data: Option<Value>,
    },
    #[error("ACP '{operation}' timed out after {timeout_ms} ms")]
    Timeout {
        operation: &'static str,
        timeout_ms: u64,
    },
    #[error("invalid cwd: {0}")]
    InvalidCwd(String),
    #[error("invalid state: {0}")]
    InvalidState(String),
    #[error("invalid executable: {0}")]
    InvalidExecutable(String),
    #[error("ACP transport closed")]
    TransportClosed,
    #[error("ACP protocol error: {0}")]
    Protocol(String),
    #[error("ACP process error: {0}")]
    ProcessTree(String),
    #[error("ACP cancelled")]
    Cancelled,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_verbatim_prefix_handles_drive_unc_case_and_non_verbatim() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\alice\workspace")),
            PathBuf::from(r"C:\Users\alice\workspace")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\fileserver\share\project")),
            PathBuf::from(r"\\fileserver\share\project")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\unc\fileserver\share\project")),
            PathBuf::from(r"\\fileserver\share\project")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\Unc\fileserver\share\project")),
            PathBuf::from(r"\\fileserver\share\project")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Users\alice\workspace")),
            PathBuf::from(r"C:\Users\alice\workspace")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new("/Users/alice/workspace")),
            PathBuf::from("/Users/alice/workspace")
        );
    }
}
