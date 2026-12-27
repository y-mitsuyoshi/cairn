//! Binary multiplexed stdio framing (`CRNP` magic + FrameType + BE u32 length)
//! carrying JSON-RPC 2.0 (`0x01`) control messages and Apache Arrow IPC (`0x02`) batches.

use cairn_core::{CairnError, CairnResult};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

/// 4-byte protocol magic prefix (`b"CRNP"`).
pub const FRAME_MAGIC: [u8; 4] = *b"CRNP";

/// Maximum permitted single frame payload (64 MiB) to bound memory against malformed plugins.
pub const MAX_FRAME_PAYLOAD_BYTES: u32 = 64 * 1024 * 1024;

/// Multiplexed channel discriminator byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameType {
    JsonRpc = 0x01,
    ArrowIpc = 0x02,
}

impl FrameType {
    pub fn from_byte(b: u8) -> CairnResult<Self> {
        match b {
            0x01 => Ok(Self::JsonRpc),
            0x02 => Ok(Self::ArrowIpc),
            other => Err(CairnError::protocol(format!(
                "unknown sidecar frame type: 0x{other:02x}"
            ))),
        }
    }
}

/// Decoded binary frame transported over stdio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarFrame {
    pub frame_type: FrameType,
    pub payload: Vec<u8>,
}

/// Write a single `CRNP` frame cleanly to an async sink.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame_type: FrameType,
    payload: &[u8],
) -> CairnResult<()> {
    let len = u32::try_from(payload.len())
        .map_err(|_| CairnError::protocol("sidecar frame payload exceeds u32::MAX"))?;
    if len > MAX_FRAME_PAYLOAD_BYTES {
        return Err(CairnError::protocol(format!(
            "sidecar frame payload length {len} exceeds maximum {MAX_FRAME_PAYLOAD_BYTES}"
        )));
    }
    let mut header = [0u8; 9];
    header[0..4].copy_from_slice(&FRAME_MAGIC);
    header[4] = frame_type as u8;
    header[5..9].copy_from_slice(&len.to_be_bytes());

    writer.write_all(&header).await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}

/// Read the next `CRNP` frame from an async stream; returns `Ok(None)` ONLY on clean
/// 0-byte EOF at a frame boundary. Unexpected EOF mid-header or mid-payload returns
/// `CairnError::Protocol`.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> CairnResult<Option<SidecarFrame>> {
    let mut header = [0u8; 9];
    let mut read_so_far = 0usize;
    while read_so_far < header.len() {
        let n = reader
            .read(&mut header[read_so_far..])
            .await
            .map_err(CairnError::io)?;
        if n == 0 {
            if read_so_far == 0 {
                return Ok(None);
            }
            return Err(CairnError::protocol(format!(
                "unexpected EOF reading sidecar frame header ({read_so_far}/{} bytes)",
                header.len()
            )));
        }
        read_so_far += n;
    }

    if header[0..4] != FRAME_MAGIC {
        return Err(CairnError::protocol(
            "invalid sidecar frame magic (expected CRNP)",
        ));
    }
    let frame_type = FrameType::from_byte(header[4])?;
    let payload_len = u32::from_be_bytes([header[5], header[6], header[7], header[8]]);
    if payload_len > MAX_FRAME_PAYLOAD_BYTES {
        return Err(CairnError::protocol(format!(
            "incoming sidecar frame length {payload_len} exceeds limit {MAX_FRAME_PAYLOAD_BYTES}"
        )));
    }

    let mut payload = vec![0u8; payload_len as usize];
    reader.read_exact(&mut payload).await.map_err(|err| {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            CairnError::protocol(format!(
                "unexpected EOF reading sidecar frame payload (expected {payload_len} bytes)"
            ))
        } else {
            CairnError::io(err)
        }
    })?;

    Ok(Some(SidecarFrame {
        frame_type,
        payload,
    }))
}

/// Encode an `0x02` Arrow IPC payload: `[16-byte request_id UUID][Arrow IPC stream bytes]`.
pub fn encode_arrow_frame_payload(request_id: Uuid, arrow_ipc_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + arrow_ipc_bytes.len());
    out.extend_from_slice(request_id.as_bytes());
    out.extend_from_slice(arrow_ipc_bytes);
    out
}

/// Decode an `0x02` Arrow IPC payload into `(request_id, arrow_ipc_bytes)`.
pub fn decode_arrow_frame_payload(payload: &[u8]) -> CairnResult<(Uuid, &[u8])> {
    if payload.len() < 16 {
        return Err(CairnError::protocol(
            "arrow IPC sidecar frame shorter than 16-byte request_id prefix",
        ));
    }
    let mut uuid_bytes = [0u8; 16];
    uuid_bytes.copy_from_slice(&payload[..16]);
    Ok((Uuid::from_bytes(uuid_bytes), &payload[16..]))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

impl JsonRpcRequest {
    pub fn call(id: u64, method: impl Into<String>, params: serde_json::Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: Some(id),
            method: method.into(),
            params,
        }
    }

    pub fn notification(method: impl Into<String>, params: serde_json::Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: None,
            method: method.into(),
            params,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcErrorObj {
    pub code: i64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcErrorObj>,
}

impl JsonRpcResponse {
    pub fn ok(id: u64, result: serde_json::Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: u64, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(JsonRpcErrorObj {
                code,
                message: message.into(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[tokio::test]
    async fn read_frame_returns_none_on_clean_eof_and_error_on_truncated_frame() {
        // 0-byte clean EOF -> Ok(None)
        let mut empty = Cursor::new(Vec::<u8>::new());
        assert_eq!(read_frame(&mut empty).await.unwrap(), None);

        // Partial header EOF (1, 4, and 8 bytes) -> Err(CairnError::Protocol)
        for partial in [&b"C"[..], &b"CRNP"[..], &b"CRNP\x01\x00\x00\x00"[..]] {
            let mut cur = Cursor::new(partial.to_vec());
            let err = read_frame(&mut cur).await.unwrap_err();
            assert!(
                matches!(err, CairnError::Protocol(_)),
                "expected Protocol error for partial header len {}, got: {err}",
                partial.len()
            );
        }

        // Valid 9-byte header claiming 16 bytes, but only 5 bytes present -> Err(CairnError::Protocol)
        let mut trunc_payload = Vec::new();
        trunc_payload.extend_from_slice(&FRAME_MAGIC);
        trunc_payload.push(FrameType::JsonRpc as u8);
        trunc_payload.extend_from_slice(&16u32.to_be_bytes());
        trunc_payload.extend_from_slice(b"hello");
        let mut cur = Cursor::new(trunc_payload);
        let err = read_frame(&mut cur).await.unwrap_err();
        assert!(matches!(err, CairnError::Protocol(_)), "got: {err}");

        // Valid round-trip frame followed by clean EOF -> Some(frame) then None
        let mut buf = Vec::new();
        write_frame(&mut buf, FrameType::JsonRpc, br#"{"ok":true}"#)
            .await
            .unwrap();
        let mut cur = Cursor::new(buf);
        let frame = read_frame(&mut cur).await.unwrap().unwrap();
        assert_eq!(frame.frame_type, FrameType::JsonRpc);
        assert_eq!(frame.payload, br#"{"ok":true}"#);
        assert_eq!(read_frame(&mut cur).await.unwrap(), None);
    }
}
