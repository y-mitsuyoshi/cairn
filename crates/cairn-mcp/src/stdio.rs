//! Standard MCP `stdio` transport (async newline-delimited JSON-RPC 2.0 over stdin/stdout).
//!
//! Security & framing invariants:
//! - Writes strictly valid newline-delimited JSON-RPC 2.0 frames to `stdout`; NEVER emits logs
//!   or diagnostics to `stdout` (diagnostics go to `stderr` only).
//! - Caps each incoming frame to `MAX_STDIO_LINE_BYTES` (1 MiB) to prevent unbounded allocations.

use std::sync::Arc;

use cairn_core::{CairnError, CairnResult};
use serde_json::Value;
use tokio::io::{self, AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

use crate::protocol::{JsonRpcResponse, JSONRPC_INVALID_REQUEST};
use crate::server::McpServer;

/// Maximum bytes accepted per newline-delimited JSON-RPC frame on `stdio` (`1 MiB`).
pub const MAX_STDIO_LINE_BYTES: usize = 1024 * 1024;

/// Run the open-standard MCP server over the process's `stdin` and `stdout`.
pub async fn run_stdio_server(
    server: Arc<McpServer>,
    cancel: CancellationToken,
) -> CairnResult<()> {
    let stdin = BufReader::new(io::stdin());
    let stdout = io::stdout();
    run_stdio_io(server, stdin, stdout, cancel).await
}

/// Run the newline-delimited JSON-RPC 2.0 loop over arbitrary async reader/writer streams
/// (used both by `run_stdio_server` and deterministic in-memory unit tests).
pub async fn run_stdio_io<R, W>(
    server: Arc<McpServer>,
    mut reader: R,
    mut writer: W,
    cancel: CancellationToken,
) -> CairnResult<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut raw_buf: Vec<u8> = Vec::new();

    loop {
        raw_buf.clear();

        let bytes_read = tokio::select! {
            _ = cancel.cancelled() => break,
            res = read_bounded_line(&mut reader, &mut raw_buf, MAX_STDIO_LINE_BYTES) => res?,
        };

        if bytes_read == 0 {
            // Clean EOF on stdin.
            break;
        }

        if raw_buf.len() > MAX_STDIO_LINE_BYTES {
            let err_resp = JsonRpcResponse::err(
                Value::Null,
                JSONRPC_INVALID_REQUEST,
                format!(
                    "JSON-RPC message exceeds maximum stdio frame size of {} bytes",
                    MAX_STDIO_LINE_BYTES
                ),
            );
            write_json_line(&mut writer, &err_resp).await?;
            continue;
        }

        let line = match std::str::from_utf8(&raw_buf) {
            Ok(s) => s.trim(),
            Err(_) => {
                let err_resp = JsonRpcResponse::err(
                    Value::Null,
                    JSONRPC_INVALID_REQUEST,
                    "JSON-RPC frame is not valid UTF-8",
                );
                write_json_line(&mut writer, &err_resp).await?;
                continue;
            }
        };

        if line.is_empty() {
            continue;
        }

        if let Some(resp) = server.handle_json_str(line).await {
            write_json_line(&mut writer, &resp).await?;
        }
    }

    writer.flush().await.map_err(CairnError::io)?;
    Ok(())
}

async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> CairnResult<usize> {
    let mut total = 0usize;
    loop {
        let available = reader.fill_buf().await.map_err(CairnError::io)?;
        if available.is_empty() {
            return Ok(total);
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            if buf.len() <= max_bytes {
                let remaining = (max_bytes + 1).saturating_sub(buf.len());
                buf.extend_from_slice(&available[..take.min(remaining)]);
            }
            reader.consume(take);
            total = total.saturating_add(take);
            return Ok(total);
        }
        let len = available.len();
        if buf.len() <= max_bytes {
            let remaining = (max_bytes + 1).saturating_sub(buf.len());
            buf.extend_from_slice(&available[..len.min(remaining)]);
        }
        reader.consume(len);
        total = total.saturating_add(len);
    }
}

async fn write_json_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    response: &JsonRpcResponse,
) -> CairnResult<()> {
    let mut encoded = serde_json::to_vec(response)?;
    encoded.push(b'\n');
    writer.write_all(&encoded).await.map_err(CairnError::io)?;
    writer.flush().await.map_err(CairnError::io)?;
    Ok(())
}
