//! Async stdio NDJSON JSON-RPC 2.0 transport with 4 MiB line cap, request
//! correlation, non-blocking inbound/update dispatch, and 64 KiB redacted
//! stderr ring buffer.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use tokio::time::{timeout_at, Instant};

use crate::protocol::{
    is_question_request_method, JsonRpcId, JsonRpcMessage, QuestionResponse,
    RequestPermissionResponse, SessionUpdateNotification, JSON_RPC_INVALID_REQUEST,
    JSON_RPC_METHOD_NOT_FOUND, JSON_RPC_VERSION,
};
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

fn is_word_boundary_before(s: &str, idx: usize) -> bool {
    idx == 0 || !s.as_bytes()[idx - 1].is_ascii_alphanumeric() && s.as_bytes()[idx - 1] != b'_'
}

fn redact_pem_blocks_stateful(input: &str, in_pem_block: &mut bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    if *in_pem_block {
        let lower = rest.to_ascii_lowercase();
        if let Some(end_rel) = lower.find("-----end") {
            let after_end = &lower[end_rel + 8..];
            if let Some(end_dashes) = after_end.find("-----") {
                out.push_str("<redacted>");
                let consumed = end_rel + 8 + end_dashes + 5;
                rest = &rest[consumed..];
                *in_pem_block = false;
            } else {
                out.push_str("<redacted>");
                return out;
            }
        } else {
            out.push_str("<redacted>");
            return out;
        }
    }
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        let Some(begin_pos) = lower.find("-----begin") else {
            out.push_str(rest);
            break;
        };
        let after_begin = &lower[begin_pos..];
        let Some(header_end_rel) = after_begin.find("-----") else {
            out.push_str(rest);
            break;
        };
        let rest_after_first = &after_begin[header_end_rel + 5..];
        let Some(second_dashes_rel) = rest_after_first.find("-----") else {
            out.push_str(rest);
            break;
        };
        let header = &rest_after_first[..second_dashes_rel];
        if !header.contains("private key") {
            let advance = begin_pos + header_end_rel + 5 + second_dashes_rel + 5;
            out.push_str(&rest[..advance]);
            rest = &rest[advance..];
            continue;
        }
        out.push_str(&rest[..begin_pos]);
        out.push_str("<redacted>");
        let body_start = begin_pos + header_end_rel + 5 + second_dashes_rel + 5;
        let tail_lower = &lower[body_start..];
        if let Some(end_rel) = tail_lower.find("-----end") {
            let after_end = &tail_lower[end_rel + 8..];
            if let Some(end_dashes) = after_end.find("-----") {
                let consumed = body_start + end_rel + 8 + end_dashes + 5;
                rest = &rest[consumed..];
                continue;
            }
        }
        // Multiline or truncated PEM block without closing trailer on this line:
        // redact to end of line and stay in PEM-block state across subsequent lines.
        *in_pem_block = true;
        break;
    }
    out
}

fn find_next_secret(rest: &str) -> Option<(usize, usize, bool)> {
    const KV_KEYS: &[&str] = &[
        "eostage_mcp_token",
        "openai_api_key",
        "anthropic_api_key",
        "gemini_api_key",
        "google_api_key",
        "access_token",
        "refresh_token",
        "api_key",
        "apikey",
        "api-key",
        "password",
        "secret",
        "token",
    ];
    const PREFIX_KEYS: &[&str] = &[
        "github_pat_",
        "ghp_",
        "gho_",
        "xoxb-",
        "ya29.",
        "aiza",
        "sk-",
    ];

    let lower = rest.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut best: Option<(usize, usize, bool)> = None;
    let mut consider = |start: usize, val_start: usize, keep_prefix: bool| {
        if best.is_none_or(|(b_start, _, _)| start < b_start) {
            best = Some((start, val_start, keep_prefix));
        }
    };

    // 1. Key-value / JSON patterns: key['"]? \s* [:=] \s* value
    for &k in KV_KEYS {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(k) {
            let pos = search_from + rel;
            search_from = pos + k.len();
            if !is_word_boundary_before(&lower, pos) {
                continue;
            }
            let mut idx = pos + k.len();
            if matches!(bytes.get(idx), Some(b'"' | b'\'')) {
                idx += 1;
            }
            while bytes.get(idx).is_some_and(u8::is_ascii_whitespace) {
                idx += 1;
            }
            if !matches!(bytes.get(idx), Some(b'=' | b':')) {
                continue;
            }
            idx += 1;
            while bytes.get(idx).is_some_and(u8::is_ascii_whitespace) {
                idx += 1;
            }
            consider(pos, idx, true);
            break;
        }
    }

    // 2. Bearer <whitespace> <token>
    {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find("bearer") {
            let pos = search_from + rel;
            search_from = pos + 6;
            if !is_word_boundary_before(&lower, pos) {
                continue;
            }
            let mut idx = pos + 6;
            if !bytes.get(idx).is_some_and(u8::is_ascii_whitespace) {
                continue;
            }
            while bytes.get(idx).is_some_and(u8::is_ascii_whitespace) {
                idx += 1;
            }
            consider(pos, idx, true);
            break;
        }
    }

    // 3. Standalone token prefixes
    for &p in PREFIX_KEYS {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(p) {
            let pos = search_from + rel;
            search_from = pos + p.len();
            if !is_word_boundary_before(&lower, pos) {
                continue;
            }
            consider(pos, pos, false);
            break;
        }
    }

    best
}

pub fn redact_sensitive_text(input: &str) -> String {
    let mut in_pem_block = false;
    redact_sensitive_text_stateful(input, &mut in_pem_block)
}

fn redact_sensitive_text_stateful(input: &str, in_pem_block: &mut bool) -> String {
    let pem_redacted = redact_pem_blocks_stateful(input, in_pem_block);
    let mut out = String::with_capacity(pem_redacted.len());
    let mut rest = pem_redacted.as_str();
    while !rest.is_empty() {
        let Some((_, val_start, keep_prefix)) = find_next_secret(rest) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..val_start]);
        let after = &rest[val_start..];
        let first_byte = after.as_bytes().first().copied();
        if keep_prefix && matches!(first_byte, Some(b'"' | b'\'')) {
            let quote = first_byte.unwrap_or(b'"');
            out.push(quote as char);
            out.push_str("<redacted>");
            let inner = &after[1..];
            let mut escaped = false;
            let mut close_idx = None;
            for (i, b) in inner.bytes().enumerate() {
                if escaped {
                    escaped = false;
                    continue;
                }
                if b == b'\\' {
                    escaped = true;
                } else if b == quote {
                    close_idx = Some(i);
                    break;
                }
            }
            if let Some(ci) = close_idx {
                out.push(quote as char);
                rest = &inner[ci + 1..];
            } else {
                rest = "";
            }
        } else {
            out.push_str("<redacted>");
            let n = after
                .find(|c: char| {
                    c.is_ascii_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | ']' | '}')
                })
                .unwrap_or(after.len());
            rest = &after[n..];
        }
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
            let mut total = next_len;
            reader.consume(take);
            if !done {
                loop {
                    let rem = reader.fill_buf().await?;
                    if rem.is_empty() {
                        break;
                    }
                    if let Some(pos) = rem.iter().position(|&b| b == b'\n') {
                        total = total.saturating_add(pos + 1);
                        reader.consume(pos + 1);
                        break;
                    }
                    let len = rem.len();
                    total = total.saturating_add(len);
                    reader.consume(len);
                }
            }
            return Err(AcpError::FrameTooLarge {
                limit: max,
                actual: total,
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
    dropped_updates: Arc<AtomicU64>,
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
        let stdin = Arc::new(AsyncMutex::new(stdin));
        let pending: PendingMap = Arc::new(AsyncMutex::new(HashMap::new()));
        let stderr_buf = Arc::new(Mutex::new(VecDeque::new()));
        let dropped_updates = Arc::new(AtomicU64::new(0));
        let (update_tx, update_rx) = mpsc::channel(UPDATE_CHANNEL_CAPACITY);
        let (inbound_tx, inbound_rx) = mpsc::channel(64);
        let stdout_task = tokio::spawn(stdout_loop(
            BufReader::new(stdout),
            Arc::clone(&stdin),
            Arc::clone(&pending),
            update_tx,
            inbound_tx,
            Arc::clone(&dropped_updates),
        ));
        let stderr_task =
            tokio::spawn(stderr_loop(BufReader::new(stderr), Arc::clone(&stderr_buf)));
        (
            Self {
                stdin,
                next_id: AtomicI64::new(1),
                pending,
                stderr_buf,
                dropped_updates,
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
        let deadline = Instant::now() + wait;
        let timeout_ms = wait.as_millis().min(u64::MAX as u128) as u64;
        let id = JsonRpcId::Number(self.next_id.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id.clone(), tx);
        match timeout_at(
            deadline,
            write_ndjson_to_stdin(
                &self.stdin,
                &JsonRpcMessage::request(id.clone(), method, params),
            ),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                self.pending.lock().await.remove(&id);
                return Err(e);
            }
            Err(_) => {
                self.pending.lock().await.remove(&id);
                return Err(AcpError::Timeout {
                    operation: method,
                    timeout_ms,
                });
            }
        }
        let resp = match timeout_at(deadline, rx).await {
            Ok(Ok(r)) => r?,
            Ok(Err(_)) => return Err(AcpError::TransportClosed),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                return Err(AcpError::Timeout {
                    operation: method,
                    timeout_ms,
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
        write_ndjson_to_stdin(&self.stdin, &JsonRpcMessage::notification(method, params)).await
    }

    pub async fn send_response(&self, resp: &JsonRpcMessage) -> AcpResult<()> {
        write_ndjson_to_stdin(&self.stdin, resp).await
    }

    pub fn stderr_snapshot(&self) -> String {
        let g = self
            .stderr_buf
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        String::from_utf8_lossy(&g.iter().copied().collect::<Vec<u8>>()).into_owned()
    }

    pub fn dropped_updates(&self) -> u64 {
        self.dropped_updates.load(Ordering::Relaxed)
    }
}

impl Drop for AcpTransport {
    fn drop(&mut self) {
        self.stdout_task.abort();
        self.stderr_task.abort();
    }
}

async fn write_ndjson_to_stdin<T: serde::Serialize>(
    stdin: &Arc<AsyncMutex<ChildStdin>>,
    value: &T,
) -> AcpResult<()> {
    let mut bytes = serde_json::to_vec(value)?;
    if bytes.len() + 1 > MAX_ACP_LINE_BYTES {
        return Err(AcpError::FrameTooLarge {
            limit: MAX_ACP_LINE_BYTES,
            actual: bytes.len() + 1,
        });
    }
    bytes.push(b'\n');
    let mut guard = stdin.lock().await;
    guard.write_all(&bytes).await?;
    guard.flush().await?;
    Ok(())
}

fn spawn_reply(stdin: &Arc<AsyncMutex<ChildStdin>>, resp: JsonRpcMessage) {
    let stdin = Arc::clone(stdin);
    tokio::spawn(async move {
        let _ = write_ndjson_to_stdin(&stdin, &resp).await;
    });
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
    stdin: Arc<AsyncMutex<ChildStdin>>,
    pending: PendingMap,
    update_tx: mpsc::Sender<SessionUpdateNotification>,
    inbound_tx: mpsc::Sender<InboundRequest>,
    dropped_updates: Arc<AtomicU64>,
) {
    loop {
        match read_bounded_line(&mut reader, MAX_ACP_LINE_BYTES).await {
            Ok(Some(line)) => {
                let s = line.trim();
                if s.is_empty() {
                    continue;
                }
                let Ok(raw_val) = serde_json::from_str::<Value>(s) else {
                    tracing::warn!("ignoring malformed ACP stdout JSON");
                    continue;
                };
                let (has_result, has_error) = raw_val.as_object().map_or((false, false), |o| {
                    (o.contains_key("result"), o.contains_key("error"))
                });
                let Ok(msg) = serde_json::from_value::<JsonRpcMessage>(raw_val) else {
                    tracing::warn!("ignoring non-JSON-RPC ACP stdout frame");
                    continue;
                };
                if msg.jsonrpc != JSON_RPC_VERSION {
                    tracing::warn!("ignoring ACP frame with jsonrpc='{}'", msg.jsonrpc);
                    let pending_tx = match (&msg.id, msg.method.as_deref()) {
                        (Some(id), None) => pending.lock().await.remove(id),
                        _ => None,
                    };
                    if let Some(tx) = pending_tx {
                        let _ = tx.send(Err(AcpError::Protocol(format!(
                            "invalid jsonrpc version '{}'",
                            msg.jsonrpc
                        ))));
                    }
                    continue;
                }
                match (&msg.id, msg.method.as_deref()) {
                    (Some(id), None) if id.validate().is_ok() => {
                        if let Some(tx) = pending.lock().await.remove(id) {
                            if has_result ^ has_error {
                                let _ = tx.send(Ok(msg));
                            } else {
                                let _ = tx.send(Err(AcpError::Protocol(
                                    "malformed JSON-RPC response: expected exactly one of result or error"
                                        .into(),
                                )));
                            }
                        }
                    }
                    (Some(id), Some(m)) => {
                        if id.validate().is_err() {
                            spawn_reply(
                                &stdin,
                                JsonRpcMessage::response_err(
                                    None,
                                    JSON_RPC_INVALID_REQUEST,
                                    "Invalid Request",
                                ),
                            );
                        } else if m != "session/request_permission"
                            && !is_question_request_method(m)
                        {
                            spawn_reply(
                                &stdin,
                                JsonRpcMessage::response_err(
                                    Some(id.clone()),
                                    JSON_RPC_METHOD_NOT_FOUND,
                                    format!("Method not found: {m}"),
                                ),
                            );
                        } else {
                            let req = InboundRequest {
                                id: id.clone(),
                                method: m.into(),
                                params: msg.params.unwrap_or(Value::Null),
                            };
                            if let Err(TrySendError::Full(_) | TrySendError::Closed(_)) =
                                inbound_tx.try_send(req)
                            {
                                let cancelled = if is_question_request_method(m) {
                                    serde_json::to_value(QuestionResponse::cancelled())
                                        .unwrap_or(Value::Null)
                                } else {
                                    serde_json::to_value(RequestPermissionResponse::cancelled())
                                        .unwrap_or(Value::Null)
                                };
                                spawn_reply(
                                    &stdin,
                                    JsonRpcMessage::response_ok(id.clone(), cancelled),
                                );
                            }
                        }
                    }
                    (None, Some("session/update")) => match msg.params {
                        Some(p) => match serde_json::from_value::<SessionUpdateNotification>(p) {
                            Ok(n) => {
                                if let Err(TrySendError::Full(_)) = update_tx.try_send(n) {
                                    let prev = dropped_updates.fetch_add(1, Ordering::Relaxed);
                                    if prev == 0 || (prev + 1).is_multiple_of(100) {
                                        tracing::warn!(
                                            dropped = prev + 1,
                                            "ACP session/update channel full; dropping chunk to keep transport non-blocking"
                                        );
                                    }
                                }
                            }
                            Err(e) => {
                                tracing::warn!("ignoring unparseable ACP session/update: {e}");
                            }
                        },
                        None => {
                            tracing::warn!("ignoring ACP session/update with missing params");
                        }
                    },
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

fn push_redacted_stderr_line(
    buf: &Arc<Mutex<VecDeque<u8>>>,
    raw: &[u8],
    truncated: bool,
    in_pem_block: &mut bool,
) {
    let mut trimmed = raw;
    while matches!(trimmed.last(), Some(b'\n' | b'\r')) {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    let decoded = String::from_utf8_lossy(trimmed);
    let mut redacted = redact_sensitive_text_stateful(&decoded, in_pem_block);
    if truncated {
        redacted.push_str(" [truncated]");
    }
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

async fn stderr_loop(mut reader: BufReader<ChildStderr>, buf: Arc<Mutex<VecDeque<u8>>>) {
    let mut line_buf = Vec::new();
    let mut truncated = false;
    let mut in_pem_block = false;
    loop {
        let avail = match reader.fill_buf().await {
            Ok([]) => {
                if !line_buf.is_empty() {
                    push_redacted_stderr_line(&buf, &line_buf, truncated, &mut in_pem_block);
                }
                break;
            }
            Ok(b) => b,
            Err(_) => break,
        };
        let (take, saw_nl) = avail
            .iter()
            .position(|&b| b == b'\n')
            .map_or((avail.len(), false), |p| (p + 1, true));
        if !truncated {
            let remaining = STDERR_RING_BYTES.saturating_sub(line_buf.len());
            let copy_len = take.min(remaining);
            line_buf.extend_from_slice(&avail[..copy_len]);
            if copy_len < take {
                truncated = true;
            }
        }
        reader.consume(take);
        if saw_nl {
            push_redacted_stderr_line(&buf, &line_buf, truncated, &mut in_pem_block);
            line_buf.clear();
            truncated = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_pem_redaction_preserves_state_across_multiline_blocks() {
        let buf = Arc::new(Mutex::new(VecDeque::new()));
        let mut in_pem = false;
        let begin_line = format!("-----BEGIN {}-----\n", "PRIVATE KEY");
        let end_line = format!("-----END {}----- trailing ok\n", "PRIVATE KEY");
        for line in [
            b"before key\n".as_slice(),
            begin_line.as_bytes(),
            b"syntheticKeyBodyLine1\n".as_slice(),
            b"syntheticKeyBodyLine2==\n".as_slice(),
            end_line.as_bytes(),
            b"after key visible\n".as_slice(),
        ] {
            push_redacted_stderr_line(&buf, line, false, &mut in_pem);
        }
        assert!(!in_pem, "PEM block state must reset after END marker");
        let snapshot = {
            let g = buf.lock().unwrap();
            String::from_utf8_lossy(&g.iter().copied().collect::<Vec<u8>>()).into_owned()
        };
        assert!(snapshot.contains("before key"));
        assert!(snapshot.contains("trailing ok"));
        assert!(snapshot.contains("after key visible"));
        assert!(!snapshot.contains("syntheticKeyBodyLine1"));
        assert!(!snapshot.contains("syntheticKeyBodyLine2"));
        assert!(!snapshot.contains("PRIVATE KEY"));
    }
}
