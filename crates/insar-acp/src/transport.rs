//! Async stdio NDJSON JSON-RPC 2.0 transport with 4 MiB line cap, request
//! correlation, inbound agent request routing, bounded updates (256), and 64 KiB
//! redacted stderr ring buffer.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::protocol::{JsonRpcId, JsonRpcMessage, SessionUpdateNotification};
use crate::{AcpError, AcpResult};

pub const MAX_ACP_LINE_BYTES: usize = 4 * 1024 * 1024;
pub const UPDATE_CHANNEL_CAPACITY: usize = 256;
pub const STDERR_RING_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct InboundRequest {
    pub id: JsonRpcId,
    pub method: String,
    pub params: Value,
}

pub fn redact_sensitive_text(input: &str) -> String {
    const KEYS: &[&str] = &[
        "bearer ",
        "api_key=",
        "apikey=",
        "api-key=",
        "api_key:",
        "eostage_mcp_token=",
        "access_token=",
        "token=",
        "sk-",
        "aiza",
        "ghp_",
        "xoxb-",
    ];
    let (mut out, mut rest) = (String::with_capacity(input.len()), input);
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        let best = KEYS
            .iter()
            .filter_map(|&k| {
                let i = lower.find(k)?;
                let mut end = if matches!(k, "sk-" | "aiza" | "ghp_" | "xoxb-") {
                    i
                } else {
                    i + k.len()
                };
                while lower.as_bytes().get(end) == Some(&b' ') {
                    end += 1;
                }
                Some((i, end))
            })
            .min_by_key(|&(i, _)| i);
        let Some((_, end)) = best else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..end]);
        out.push_str("<redacted>");
        let after = &rest[end..];
        let n = after
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | ']' | '}')
            })
            .unwrap_or(after.len());
        rest = &after[n..];
    }
    out
}

pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max: usize,
) -> AcpResult<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let avail = reader.fill_buf().await?;
        if avail.is_empty() {
            return if buf.is_empty() { Ok(None) } else { break };
        }
        let (take, done) = avail
            .iter()
            .position(|&b| b == b'\n')
            .map_or((avail.len(), false), |p| (p + 1, true));
        let next_len = buf.len().saturating_add(take);
        if next_len > max {
            reader.consume(take);
            return Err(AcpError::FrameTooLarge {
                limit: max,
                actual: next_len,
            });
        }
        buf.extend_from_slice(&avail[..take]);
        reader.consume(take);
        if done {
            break;
        }
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|e| AcpError::Protocol(format!("invalid UTF-8: {e}")))
}

type PendingMap = Arc<AsyncMutex<HashMap<JsonRpcId, oneshot::Sender<AcpResult<JsonRpcMessage>>>>>;

pub struct AcpTransport {
    stdin: Arc<AsyncMutex<ChildStdin>>,
    next_id: AtomicI64,
    pending: PendingMap,
    stderr_buf: Arc<Mutex<VecDeque<u8>>>,
    stdout_task: JoinHandle<()>,
    stderr_task: JoinHandle<()>,
}

impl AcpTransport {
    pub fn start(
        stdin: ChildStdin,
        stdout: ChildStdout,
        stderr: ChildStderr,
    ) -> (
        Self,
        mpsc::Receiver<SessionUpdateNotification>,
        mpsc::Receiver<InboundRequest>,
    ) {
        let pending: PendingMap = Arc::new(AsyncMutex::new(HashMap::new()));
        let stderr_buf = Arc::new(Mutex::new(VecDeque::new()));
        let (update_tx, update_rx) = mpsc::channel(UPDATE_CHANNEL_CAPACITY);
        let (inbound_tx, inbound_rx) = mpsc::channel(64);
        let stdout_task = tokio::spawn(stdout_loop(
            BufReader::new(stdout),
            Arc::clone(&pending),
            update_tx,
            inbound_tx,
        ));
        let stderr_task =
            tokio::spawn(stderr_loop(BufReader::new(stderr), Arc::clone(&stderr_buf)));
        (
            Self {
                stdin: Arc::new(AsyncMutex::new(stdin)),
                next_id: AtomicI64::new(1),
                pending,
                stderr_buf,
                stdout_task,
                stderr_task,
            },
            update_rx,
            inbound_rx,
        )
    }

    pub async fn send_request(
        &self,
        method: &'static str,
        params: Option<Value>,
        wait: Duration,
    ) -> AcpResult<Value> {
        let id = JsonRpcId::Number(self.next_id.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id.clone(), tx);
        if let Err(e) = self
            .write_ndjson(&JsonRpcMessage::request(id.clone(), method, params))
            .await
        {
            self.pending.lock().await.remove(&id);
            return Err(e);
        }
        let resp = match timeout(wait, rx).await {
            Ok(Ok(r)) => r?,
            Ok(Err(_)) => return Err(AcpError::TransportClosed),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                return Err(AcpError::Timeout {
                    operation: method,
                    timeout_ms: wait.as_millis().min(u64::MAX as u128) as u64,
                });
            }
        };
        if let Some(e) = resp.error {
            return Err(AcpError::Rpc {
                code: e.code,
                message: e.message,
                data: e.data,
            });
        }
        Ok(resp.result.unwrap_or(Value::Null))
    }

    pub async fn send_notification(&self, method: &str, params: Option<Value>) -> AcpResult<()> {
        self.write_ndjson(&JsonRpcMessage::notification(method, params))
            .await
    }

    pub async fn send_response(&self, resp: &JsonRpcMessage) -> AcpResult<()> {
        self.write_ndjson(resp).await
    }

    pub fn stderr_snapshot(&self) -> String {
        let g = self
            .stderr_buf
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        String::from_utf8_lossy(&g.iter().copied().collect::<Vec<u8>>()).into_owned()
    }

    async fn write_ndjson<T: serde::Serialize>(&self, value: &T) -> AcpResult<()> {
        let mut bytes = serde_json::to_vec(value)?;
        if bytes.len() + 1 > MAX_ACP_LINE_BYTES {
            return Err(AcpError::FrameTooLarge {
                limit: MAX_ACP_LINE_BYTES,
                actual: bytes.len() + 1,
            });
        }
        bytes.push(b'\n');
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(&bytes).await?;
        stdin.flush().await?;
        Ok(())
    }
}

impl Drop for AcpTransport {
    fn drop(&mut self) {
        self.stdout_task.abort();
        self.stderr_task.abort();
    }
}

async fn fail_pending(pending: &PendingMap, oversize: Option<(usize, usize)>) {
    for (_, tx) in pending.lock().await.drain() {
        let _ = tx.send(Err(oversize
            .map_or(AcpError::TransportClosed, |(limit, actual)| {
                AcpError::FrameTooLarge { limit, actual }
            })));
    }
}

async fn stdout_loop(
    mut reader: BufReader<ChildStdout>,
    pending: PendingMap,
    update_tx: mpsc::Sender<SessionUpdateNotification>,
    inbound_tx: mpsc::Sender<InboundRequest>,
) {
    loop {
        match read_bounded_line(&mut reader, MAX_ACP_LINE_BYTES).await {
            Ok(Some(line)) => {
                let s = line.trim();
                if s.is_empty() {
                    continue;
                }
                let Ok(msg) = serde_json::from_str::<JsonRpcMessage>(s) else {
                    tracing::warn!("ignoring malformed ACP stdout JSON");
                    continue;
                };
                match (&msg.id, msg.method.as_deref()) {
                    (Some(id), None) if id.validate().is_ok() => {
                        if let Some(tx) = pending.lock().await.remove(id) {
                            let _ = tx.send(Ok(msg));
                        }
                    }
                    (Some(id), Some(m)) if id.validate().is_ok() => {
                        let _ = inbound_tx
                            .send(InboundRequest {
                                id: id.clone(),
                                method: m.into(),
                                params: msg.params.unwrap_or(Value::Null),
                            })
                            .await;
                    }
                    (None, Some("session/update")) => {
                        if let Some(Ok(n)) = msg.params.map(serde_json::from_value) {
                            let _ = update_tx.send(n).await;
                        }
                    }
                    _ => {}
                }
            }
            Err(AcpError::FrameTooLarge { limit, actual }) => {
                fail_pending(&pending, Some((limit, actual))).await;
                break;
            }
            _ => {
                fail_pending(&pending, None).await;
                break;
            }
        }
    }
}

async fn stderr_loop(mut reader: BufReader<ChildStderr>, buf: Arc<Mutex<VecDeque<u8>>>) {
    while let Ok(Some(line)) = read_bounded_line(&mut reader, STDERR_RING_BYTES).await {
        let redacted = redact_sensitive_text(&line);
        let mut g = buf
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for &b in redacted.as_bytes().iter().chain(std::iter::once(&b'\n')) {
            if g.len() >= STDERR_RING_BYTES {
                g.pop_front();
            }
            g.push_back(b);
        }
    }
}
