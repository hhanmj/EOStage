//! Local ACP v1 stdio client, process-tree guard, permission bridge, and CLI discovery.

pub mod adapters;
pub mod client;
pub mod discovery;
pub mod permission_bridge;
pub mod process;
pub mod protocol;
pub mod transport;

use serde_json::Value;
use thiserror::Error;

pub use adapters::*;
pub use client::*;
pub use discovery::*;
pub use permission_bridge::*;
pub use process::*;
pub use protocol::*;
pub use transport::*;

pub type AcpResult<T> = Result<T, AcpError>;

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
