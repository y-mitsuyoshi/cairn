//! Pure-Rust Microsoft SQL Server / Azure SQL TDS 7.4 & TDS 8.0 wire protocol codec.
//!
//! Zero external TDS crates, zero `unsafe`, zero `.unwrap()`/`.expect()` in production code.
//! Supports:
//! - 8-byte TDS packet framing (`SQL_BATCH 0x01`, `TABULAR_RESULT 0x04`, `ATTENTION 0x06`,
//!   `LOGIN7 0x10`, `PRELOGIN 0x12`) with 64 MiB safety cap.
//! - TDS 7.4 TLS-in-PRELOGIN via `TdsTlsHandshakeStream` (`AsyncRead`/`AsyncWrite` adapter
//!   that wraps/unwraps TDS `PRELOGIN` headers strictly during TLS handshake, then switches to
//!   zero-overhead passthrough for encrypted TDS messages) AND TDS 8.0 strict TLS-first mode.
//! - `LOGIN7` encoder with UTF-16LE fields, SQL Auth password nibble-swap XOR `0xA5`,
//!   native `ReadOnlyIntent (0x20)`, and optional Microsoft Entra `FEDAUTH` bearer token.
//! - `SQL_BATCH` with TDS 7.4 `ALL_HEADERS` transaction descriptor.
//! - `ATTENTION` out-of-band query cancellation + `DONE_ATTN` recognition.
//! - Token stream decoder (`COLMETADATA`, `ROW`, `NBCROW`, `DONE`, `DONEPROC`, `DONEINPROC`,
//!   `ERROR`, `INFO`, `ENVCHANGE`, `LOGINACK`, `FEATUREEXTACK`, `RETURNSTATUS`, `ORDER`).
//! - Lossless decoding of SQL Server fixed, nullable, variable, and PLP (`MAX`) data types.

use std::fmt::Write as _;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use arrow_schema::DataType;
use cairn_core::{CairnError, CairnResult, SecretString};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use uuid::Uuid;
use zeroize::Zeroizing;

pub const TDS_PACKET_SQL_BATCH: u8 = 0x01;
pub const TDS_PACKET_TABULAR_RESULT: u8 = 0x04;
pub const TDS_PACKET_ATTENTION: u8 = 0x06;
pub const TDS_PACKET_LOGIN7: u8 = 0x10;
pub const TDS_PACKET_PRELOGIN: u8 = 0x12;

pub const TDS_STATUS_NORMAL: u8 = 0x00;
pub const TDS_STATUS_EOM: u8 = 0x01;

pub const TDS_DEFAULT_PACKET_SIZE: usize = 4_096;
pub const MAX_TDS_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

// PRELOGIN encryption negotiation flags
pub const PRELOGIN_ENCRYPT_OFF: u8 = 0x00;
pub const PRELOGIN_ENCRYPT_ON: u8 = 0x01;
pub const PRELOGIN_ENCRYPT_NOT_SUP: u8 = 0x02;
pub const PRELOGIN_ENCRYPT_REQ: u8 = 0x03;

// DONE token status flags
pub const DONE_MORE: u16 = 0x0001;
pub const DONE_ERROR: u16 = 0x0002;
pub const DONE_COUNT: u16 = 0x0010;
pub const DONE_ATTN: u16 = 0x0020;

/// Encode a UTF-8 string into UTF-16LE bytes.
pub fn encode_utf16le(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for unit in s.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// Decode UTF-16LE bytes into a UTF-8 `String` (lossy on unpaired surrogates).
pub fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Strictly decode UTF-16LE bytes, rejecting odd byte lengths that indicate protocol corruption.
pub fn decode_utf16le_checked(bytes: &[u8]) -> CairnResult<String> {
    if bytes.len() % 2 != 0 {
        return Err(CairnError::protocol(format!(
            "invalid TDS UTF-16LE payload with odd byte length {}",
            bytes.len()
        )));
    }
    Ok(decode_utf16le(bytes))
}

/// Obfuscate a SQL Server `LOGIN7` password per MS-TDS §2.2.6.4:
/// UTF-16LE bytes, swap high/low nibbles of each byte, then XOR with `0xA5`.
pub fn obfuscate_tds_password(password: &str) -> Zeroizing<Vec<u8>> {
    let mut bytes = Zeroizing::new(encode_utf16le(password));
    for b in bytes.iter_mut() {
        *b = b.rotate_right(4) ^ 0xA5;
    }
    bytes
}

/// Write a TDS message split into `<= packet_size` packets with `EOM` on the final packet.
pub async fn write_tds_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    packet_type: u8,
    payload: &[u8],
    packet_size: usize,
) -> CairnResult<()> {
    let max_chunk = packet_size.clamp(512, 32_768).saturating_sub(8);
    if payload.is_empty() {
        let header = [
            packet_type,
            TDS_STATUS_EOM,
            0x00,
            0x08,
            0x00,
            0x00,
            0x01,
            0x00,
        ];
        writer
            .write_all(&header)
            .await
            .map_err(|e| CairnError::network(format!("TDS write failed: {e}")))?;
        writer
            .flush()
            .await
            .map_err(|e| CairnError::network(format!("TDS flush failed: {e}")))?;
        return Ok(());
    }

    let mut offset = 0usize;
    let mut packet_id: u8 = 1;
    while offset < payload.len() {
        let end = (offset + max_chunk).min(payload.len());
        let chunk = &payload[offset..end];
        let is_last = end == payload.len();
        let total_len = u16::try_from(8 + chunk.len())
            .map_err(|_| CairnError::protocol("TDS packet size exceeds u16::MAX"))?;
        let mut header = [0u8; 8];
        header[0] = packet_type;
        header[1] = if is_last {
            TDS_STATUS_EOM
        } else {
            TDS_STATUS_NORMAL
        };
        header[2..4].copy_from_slice(&total_len.to_be_bytes());
        header[6] = packet_id;
        writer
            .write_all(&header)
            .await
            .map_err(|e| CairnError::network(format!("TDS packet header write failed: {e}")))?;
        writer
            .write_all(chunk)
            .await
            .map_err(|e| CairnError::network(format!("TDS packet payload write failed: {e}")))?;
        offset = end;
        packet_id = packet_id.wrapping_add(1);
        if packet_id == 0 {
            packet_id = 1;
        }
    }
    writer
        .flush()
        .await
        .map_err(|e| CairnError::network(format!("TDS message flush failed: {e}")))?;
    Ok(())
}

/// Read a complete TDS message (reassembling multi-packet responses up to `EOM`).
pub async fn read_tds_message<R: AsyncRead + Unpin>(reader: &mut R) -> CairnResult<(u8, Vec<u8>)> {
    let mut assembled = Vec::new();
    let mut first_type = 0u8;
    loop {
        let mut header = [0u8; 8];
        reader
            .read_exact(&mut header)
            .await
            .map_err(|e| CairnError::network(format!("TDS packet header read failed: {e}")))?;
        let ptype = header[0];
        let status = header[1];
        let total_len = usize::from(u16::from_be_bytes([header[2], header[3]]));
        if total_len < 8 {
            return Err(CairnError::protocol(format!(
                "invalid TDS packet length {total_len} (< 8)"
            )));
        }
        if first_type == 0 {
            first_type = ptype;
        }
        let payload_len = total_len - 8;
        if assembled.len().saturating_add(payload_len) > MAX_TDS_MESSAGE_BYTES {
            return Err(CairnError::protocol(
                "TDS response message exceeded 64 MiB safety limit",
            ));
        }
        let start = assembled.len();
        assembled.resize(start + payload_len, 0);
        if payload_len > 0 {
            reader
                .read_exact(&mut assembled[start..])
                .await
                .map_err(|e| CairnError::network(format!("TDS packet payload read failed: {e}")))?;
        }
        if (status & TDS_STATUS_EOM) != 0 {
            return Ok((first_type, assembled));
        }
    }
}

/// Encode a TDS 7.4 `PRELOGIN` payload requesting the given `encryption` flag.
pub fn encode_prelogin(encryption: u8) -> Vec<u8> {
    // 5 option entries * 5 bytes + 1 terminator = 26 bytes header
    let header_len: u16 = 26;
    let ver_off = header_len;
    let enc_off = ver_off + 6;
    let inst_off = enc_off + 1;
    let tid_off = inst_off + 1;
    let mars_off = tid_off + 4;

    let mut buf = Vec::with_capacity(usize::from(mars_off) + 1);
    // VERSION (0x00, 6B)
    buf.push(0x00);
    buf.extend_from_slice(&ver_off.to_be_bytes());
    buf.extend_from_slice(&6u16.to_be_bytes());
    // ENCRYPTION (0x01, 1B)
    buf.push(0x01);
    buf.extend_from_slice(&enc_off.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes());
    // INSTOPT (0x02, 1B)
    buf.push(0x02);
    buf.extend_from_slice(&inst_off.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes());
    // THREADID (0x03, 4B)
    buf.push(0x03);
    buf.extend_from_slice(&tid_off.to_be_bytes());
    buf.extend_from_slice(&4u16.to_be_bytes());
    // MARS (0x04, 1B)
    buf.push(0x04);
    buf.extend_from_slice(&mars_off.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes());
    // TERMINATOR
    buf.push(0xFF);

    // Data section
    buf.extend_from_slice(&[16, 0, 0, 0, 0, 0]);
    buf.push(encryption);
    buf.push(0x00);
    buf.extend_from_slice(&0u32.to_be_bytes());
    buf.push(0x00);
    buf
}

/// Parse server's `PRELOGIN` response and extract the negotiated `ENCRYPTION` option byte.
pub fn decode_prelogin_encryption(payload: &[u8]) -> CairnResult<u8> {
    let mut pos = 0usize;
    while pos < payload.len() {
        let token = payload[pos];
        if token == 0xFF {
            break;
        }
        if pos + 5 > payload.len() {
            return Err(CairnError::protocol("truncated TDS PRELOGIN option entry"));
        }
        let offset = usize::from(u16::from_be_bytes([payload[pos + 1], payload[pos + 2]]));
        let len = usize::from(u16::from_be_bytes([payload[pos + 3], payload[pos + 4]]));
        pos += 5;
        if token == 0x01 && len >= 1 {
            if let Some(&enc) = payload.get(offset) {
                return Ok(enc);
            }
            return Err(CairnError::protocol(
                "TDS PRELOGIN encryption offset out of bounds",
            ));
        }
    }
    Ok(PRELOGIN_ENCRYPT_NOT_SUP)
}

/// Async stream wrapper implementing TDS 7.4 TLS-in-PRELOGIN framing during the TLS handshake,
/// then switching transparently to zero-overhead passthrough once `passthrough` is set to `true`.
pub struct TdsTlsHandshakeStream<S> {
    inner: S,
    passthrough: Arc<AtomicBool>,
    // Buffered TDS PRELOGIN packet(s) ready to write during handshake
    write_buf: Vec<u8>,
    write_pos: usize,
    write_payload_len: usize,
    // Buffered decrypted/unwrapped TLS record bytes extracted from server PRELOGIN packets
    read_header: [u8; 8],
    read_header_pos: usize,
    read_payload_rem: usize,
}

impl<S> TdsTlsHandshakeStream<S> {
    pub fn new(inner: S, passthrough: Arc<AtomicBool>) -> Self {
        Self {
            inner,
            passthrough,
            write_buf: Vec::new(),
            write_pos: 0,
            write_payload_len: 0,
            read_header: [0u8; 8],
            read_header_pos: 0,
            read_payload_rem: 0,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for TdsTlsHandshakeStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.passthrough.load(Ordering::Acquire) {
            return Pin::new(&mut this.inner).poll_read(cx, buf);
        }

        // During TDS 7.4 TLS handshake, unwrap 8-byte TDS PRELOGIN headers around TLS records.
        while this.read_payload_rem == 0 {
            let mut hbuf = ReadBuf::new(&mut this.read_header[this.read_header_pos..]);
            match Pin::new(&mut this.inner).poll_read(cx, &mut hbuf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {
                    let filled = hbuf.filled().len();
                    if filled == 0 {
                        return Poll::Ready(Ok(()));
                    }
                    this.read_header_pos += filled;
                    if this.read_header_pos == 8 {
                        let pkt_len = usize::from(u16::from_be_bytes([
                            this.read_header[2],
                            this.read_header[3],
                        ]));
                        this.read_header_pos = 0;
                        if pkt_len < 8 {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "invalid TDS PRELOGIN TLS packet length",
                            )));
                        }
                        this.read_payload_rem = pkt_len - 8;
                    }
                }
            }
        }

        let want = buf.remaining().min(this.read_payload_rem);
        let mut limited = buf.take(want);
        match Pin::new(&mut this.inner).poll_read(cx, &mut limited) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => {
                let n = limited.filled().len();
                this.read_payload_rem -= n;
                buf.advance(n);
                Poll::Ready(Ok(()))
            }
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for TdsTlsHandshakeStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this.passthrough.load(Ordering::Acquire) {
            return Pin::new(&mut this.inner).poll_write(cx, buf);
        }

        if this.write_buf.is_empty() {
            if buf.is_empty() {
                return Poll::Ready(Ok(0));
            }
            let max_chunk = TDS_DEFAULT_PACKET_SIZE - 8;
            let num_packets = buf.len().div_ceil(max_chunk);
            this.write_buf.reserve(buf.len() + num_packets * 8);
            let mut offset = 0usize;
            let mut packet_id = 1u8;
            while offset < buf.len() {
                let end = (offset + max_chunk).min(buf.len());
                let chunk = &buf[offset..end];
                let status = if end == buf.len() {
                    TDS_STATUS_EOM
                } else {
                    TDS_STATUS_NORMAL
                };
                let total_len = (8 + chunk.len()) as u16;
                this.write_buf.extend_from_slice(&[
                    TDS_PACKET_PRELOGIN,
                    status,
                    (total_len >> 8) as u8,
                    (total_len & 0xFF) as u8,
                    0x00,
                    0x00,
                    packet_id,
                    0x00,
                ]);
                this.write_buf.extend_from_slice(chunk);
                offset = end;
                packet_id = packet_id.wrapping_add(1);
                if packet_id == 0 {
                    packet_id = 1;
                }
            }
            this.write_pos = 0;
            this.write_payload_len = buf.len();
        }

        while this.write_pos < this.write_buf.len() {
            match Pin::new(&mut this.inner).poll_write(cx, &this.write_buf[this.write_pos..]) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "TDS PRELOGIN TLS write returned 0 bytes",
                    )));
                }
                Poll::Ready(Ok(n)) => {
                    this.write_pos += n;
                }
            }
        }

        let payload_written = this.write_payload_len;
        this.write_buf.clear();
        this.write_pos = 0;
        this.write_payload_len = 0;
        Poll::Ready(Ok(payload_written))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// Parameters for encoding a TDS 7.4 `LOGIN7` packet.
pub struct Login7Params<'a> {
    pub host: &'a str,
    pub database: &'a str,
    pub username: &'a str,
    pub password: Option<&'a SecretString>,
    pub access_token: Option<&'a SecretString>,
    pub read_only_intent: bool,
}

/// Encode a TDS 7.4 `LOGIN7 (0x10)` payload into a `Zeroizing<Vec<u8>>`.
pub fn encode_login7(params: &Login7Params<'_>) -> CairnResult<Zeroizing<Vec<u8>>> {
    let mut header = [0u8; 94];
    let mut data = Zeroizing::new(Vec::with_capacity(256));

    // TDS 7.4 version = 0x7400_0004
    header[4..8].copy_from_slice(&0x7400_0004u32.to_le_bytes());
    // Packet size = 4096
    header[8..12].copy_from_slice(&(TDS_DEFAULT_PACKET_SIZE as u32).to_le_bytes());
    // ClientProgVer
    header[12..16].copy_from_slice(&0x0100_0000u32.to_le_bytes());
    // ClientPID
    header[16..20].copy_from_slice(&std::process::id().to_le_bytes());
    // OptionFlags1: fUseDB (0x20) | fInitLang (0x80) | fSetLang (0x40)
    header[24] = 0xE0;
    // OptionFlags2: fODBC (0x02) | fInitLangFatal (0x01)
    header[25] = 0x03;
    // TypeFlags (header[26]): fReadOnlyIntent (0x20) per MS-TDS §2.2.6.4
    header[26] = if params.read_only_intent { 0x20 } else { 0x00 };
    // OptionFlags3 (header[27]): fExtension (0x10) when FEDAUTH present
    let has_fedauth = params
        .access_token
        .is_some_and(|t| !t.expose().trim().is_empty());
    header[27] = if has_fedauth { 0x10 } else { 0x00 };
    // ClientLCID = en-US (0x0409)
    header[32..36].copy_from_slice(&0x0000_0409u32.to_le_bytes());

    let push_utf16_field =
        |hdr: &mut [u8; 94], off_pos: usize, bytes: &[u8], data: &mut Vec<u8>| -> CairnResult<()> {
            let offset = u16::try_from(94 + data.len())
                .map_err(|_| CairnError::invalid_input("TDS LOGIN7 payload exceeds 64 KiB"))?;
            let chars = u16::try_from(bytes.len() / 2)
                .map_err(|_| CairnError::invalid_input("TDS LOGIN7 field too long"))?;
            hdr[off_pos..off_pos + 2].copy_from_slice(&offset.to_le_bytes());
            hdr[off_pos + 2..off_pos + 4].copy_from_slice(&chars.to_le_bytes());
            data.extend_from_slice(bytes);
            Ok(())
        };

    // HostName (36)
    push_utf16_field(&mut header, 36, &encode_utf16le("cairn-client"), &mut data)?;
    // UserName (40) & Password (44) — omitted when using Entra FEDAUTH token
    if has_fedauth {
        push_utf16_field(&mut header, 40, &[], &mut data)?;
        push_utf16_field(&mut header, 44, &[], &mut data)?;
    } else {
        push_utf16_field(&mut header, 40, &encode_utf16le(params.username), &mut data)?;
        let obf_pw =
            obfuscate_tds_password(params.password.map(SecretString::expose).unwrap_or(""));
        push_utf16_field(&mut header, 44, &obf_pw, &mut data)?;
    }
    // AppName (48)
    push_utf16_field(&mut header, 48, &encode_utf16le("cairn"), &mut data)?;
    // ServerName (52)
    push_utf16_field(&mut header, 52, &encode_utf16le(params.host), &mut data)?;

    // Extension pointer slot (56): filled below if FEDAUTH is present
    let ext_ptr_data_offset = if has_fedauth {
        let ptr_off = u16::try_from(94 + data.len())
            .map_err(|_| CairnError::invalid_input("TDS LOGIN7 extension offset overflow"))?;
        header[56..58].copy_from_slice(&ptr_off.to_le_bytes());
        header[58..60].copy_from_slice(&4u16.to_le_bytes());
        let idx = data.len();
        data.extend_from_slice(&0u32.to_le_bytes());
        Some(idx)
    } else {
        let zero_off = u16::try_from(94 + data.len()).unwrap_or(94);
        header[56..58].copy_from_slice(&zero_off.to_le_bytes());
        header[58..60].copy_from_slice(&0u16.to_le_bytes());
        None
    };

    // CltIntName (60)
    push_utf16_field(&mut header, 60, &encode_utf16le("cairn-tds"), &mut data)?;
    // Language (64)
    push_utf16_field(&mut header, 64, &[], &mut data)?;
    // Database (68)
    push_utf16_field(&mut header, 68, &encode_utf16le(params.database), &mut data)?;
    // SSPI (78), AtchDBFile (82), ChangePassword (86) -> empty
    let tail_off = u16::try_from(94 + data.len()).unwrap_or(94);
    for pos in [78, 82, 86] {
        header[pos..pos + 2].copy_from_slice(&tail_off.to_le_bytes());
        header[pos + 2..pos + 4].copy_from_slice(&0u16.to_le_bytes());
    }

    // Optional FEDAUTH FeatureExt block
    if let (Some(ptr_idx), Some(tok)) = (ext_ptr_data_offset, params.access_token) {
        let feat_start = u32::try_from(94 + data.len())
            .map_err(|_| CairnError::invalid_input("TDS LOGIN7 FEDAUTH offset overflow"))?;
        data[ptr_idx..ptr_idx + 4].copy_from_slice(&feat_start.to_le_bytes());

        let tok_utf16 = Zeroizing::new(encode_utf16le(tok.expose()));
        let tok_len = u32::try_from(tok_utf16.len())
            .map_err(|_| CairnError::invalid_input("FEDAUTH token exceeds u32::MAX"))?;
        let feat_data_len = 1u32.saturating_add(4).saturating_add(tok_len);
        // FeatureId = 0x02 (FEDAUTH)
        data.push(0x02);
        data.extend_from_slice(&feat_data_len.to_le_bytes());
        // Options = 0x02 (SecurityToken library)
        data.push(0x02);
        data.extend_from_slice(&tok_len.to_le_bytes());
        data.extend_from_slice(&tok_utf16);
        // FeatureExt Terminator = 0xFF
        data.push(0xFF);
    }

    let total_len = u32::try_from(94 + data.len())
        .map_err(|_| CairnError::invalid_input("TDS LOGIN7 message exceeds u32::MAX"))?;
    header[0..4].copy_from_slice(&total_len.to_le_bytes());

    let mut out = Zeroizing::new(Vec::with_capacity(94 + data.len()));
    out.extend_from_slice(&header);
    out.extend_from_slice(&data);
    Ok(out)
}

/// Encode a TDS 7.4 `SQL_BATCH (0x01)` payload with mandatory `ALL_HEADERS` transaction descriptor.
pub fn encode_sql_batch(sql: &str, tx_descriptor: u64) -> Vec<u8> {
    let sql_bytes = encode_utf16le(sql);
    let mut buf = Vec::with_capacity(22 + sql_bytes.len());
    // ALL_HEADERS TotalLength = 4 + 18 = 22
    buf.extend_from_slice(&22u32.to_le_bytes());
    // Transaction Descriptor HeaderLength = 18
    buf.extend_from_slice(&18u32.to_le_bytes());
    // HeaderType = 0x0002 (Transaction Descriptor)
    buf.extend_from_slice(&0x0002u16.to_le_bytes());
    buf.extend_from_slice(&tx_descriptor.to_le_bytes());
    // OutstandingRequestCount = 1
    buf.extend_from_slice(&1u32.to_le_bytes());
    buf.extend_from_slice(&sql_bytes);
    buf
}

/// TDS column type metadata decoded from `COLMETADATA (0x81)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TdsColType {
    Null,
    Bit,
    BitN,
    Int1,
    Int2,
    Int4,
    Int8,
    IntN(u8),
    Float4,
    Float8,
    FloatN(u8),
    Money4,
    Money,
    MoneyN(u8),
    Decimal {
        precision: u8,
        scale: u8,
        max_len: u8,
    },
    Guid,
    Date,
    Time(u8),
    DateTime4,
    DateTime,
    DateTimeN(u8),
    DateTime2(u8),
    DateTimeOffset(u8),
    Binary {
        max_len: u16,
        is_plp: bool,
    },
    Varchar {
        max_len: u16,
        is_plp: bool,
    },
    NVarchar {
        max_len: u16,
        is_plp: bool,
    },
    Xml,
    LegacyText,
    LegacyNText,
    LegacyImage,
}

impl TdsColType {
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Null => "NULL",
            Self::Bit | Self::BitN => "BIT",
            Self::Int1 => "TINYINT",
            Self::Int2 => "SMALLINT",
            Self::Int4 => "INT",
            Self::Int8 => "BIGINT",
            Self::IntN(1) => "TINYINT",
            Self::IntN(2) => "SMALLINT",
            Self::IntN(4) => "INT",
            Self::IntN(_) => "BIGINT",
            Self::Float4 => "REAL",
            Self::Float8 | Self::FloatN(_) => "FLOAT",
            Self::Money4 => "SMALLMONEY",
            Self::Money | Self::MoneyN(_) => "MONEY",
            Self::Decimal { .. } => "DECIMAL",
            Self::Guid => "UNIQUEIDENTIFIER",
            Self::Date => "DATE",
            Self::Time(_) => "TIME",
            Self::DateTime4 => "SMALLDATETIME",
            Self::DateTime | Self::DateTimeN(_) => "DATETIME",
            Self::DateTime2(_) => "DATETIME2",
            Self::DateTimeOffset(_) => "DATETIMEOFFSET",
            Self::Binary { .. } | Self::LegacyImage => "VARBINARY",
            Self::Varchar { .. } | Self::LegacyText => "VARCHAR",
            Self::NVarchar { .. } | Self::LegacyNText => "NVARCHAR",
            Self::Xml => "XML",
        }
    }

    pub fn arrow_data_type(&self) -> DataType {
        match self {
            Self::Bit | Self::BitN => DataType::Boolean,
            Self::Int1
            | Self::Int2
            | Self::Int4
            | Self::IntN(1)
            | Self::IntN(2)
            | Self::IntN(4) => DataType::Int32,
            Self::Int8 | Self::IntN(_) => DataType::Int64,
            Self::Float4 | Self::Float8 | Self::FloatN(_) => DataType::Float64,
            Self::Binary { .. } | Self::LegacyImage => DataType::Binary,
            _ => DataType::Utf8,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TdsColumnMeta {
    pub name: String,
    pub nullable: bool,
    pub col_type: TdsColType,
}

#[derive(Debug, Clone)]
pub enum TdsValue {
    Null,
    Bool(bool),
    I32(i32),
    I64(i64),
    F64(f64),
    Bytes(Vec<u8>),
    Text(String),
}

impl TdsValue {
    pub fn into_string_lossless(self) -> Option<String> {
        match self {
            Self::Null => None,
            Self::Bool(b) => Some(if b { "true" } else { "false" }.to_string()),
            Self::I32(v) => Some(v.to_string()),
            Self::I64(v) => Some(v.to_string()),
            Self::F64(v) => Some(v.to_string()),
            Self::Text(s) => Some(s),
            Self::Bytes(bytes) => {
                let mut hex = String::with_capacity(2 + bytes.len() * 2);
                hex.push_str("0x");
                for b in bytes {
                    let _ = write!(&mut hex, "{b:02x}");
                }
                Some(hex)
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct TdsServerError {
    pub number: i32,
    pub state: u8,
    pub class: u8,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct TdsParsedResponse {
    pub columns: Vec<TdsColumnMeta>,
    pub rows: Vec<Vec<TdsValue>>,
    pub rows_affected: u64,
    pub saw_result_set: bool,
    pub saw_attn_ack: bool,
    pub errors: Vec<TdsServerError>,
    pub server_version: Option<String>,
    pub current_database: Option<String>,
    pub negotiated_packet_size: Option<usize>,
    pub tx_descriptor: Option<u64>,
}

struct TdsReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> TdsReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn take(&mut self, n: usize) -> CairnResult<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| CairnError::protocol("TDS token offset overflow"))?;
        if end > self.bytes.len() {
            return Err(CairnError::protocol(format!(
                "truncated TDS token stream: need {n} bytes at {}, len={}",
                self.pos,
                self.bytes.len()
            )));
        }
        let s = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn read_u8(&mut self) -> CairnResult<u8> {
        Ok(self.take(1)?[0])
    }

    fn read_u16_le(&mut self) -> CairnResult<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_i16_le(&mut self) -> CairnResult<i16> {
        let b = self.take(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32_le(&mut self) -> CairnResult<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32_le(&mut self) -> CairnResult<i32> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64_le(&mut self) -> CairnResult<u64> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_i64_le(&mut self) -> CairnResult<i64> {
        let b = self.take(8)?;
        Ok(i64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_b_varchar(&mut self) -> CairnResult<String> {
        let chars = usize::from(self.read_u8()?);
        let bytes = self.take(chars * 2)?;
        Ok(decode_utf16le(bytes))
    }

    fn read_us_varchar(&mut self) -> CairnResult<String> {
        let chars = usize::from(self.read_u16_le()?);
        let bytes = self.take(chars * 2)?;
        Ok(decode_utf16le(bytes))
    }

    fn read_plp_bytes(&mut self) -> CairnResult<Option<Vec<u8>>> {
        let total_len = self.read_u64_le()?;
        if total_len == 0xFFFF_FFFF_FFFF_FFFF {
            return Ok(None);
        }
        let cap = if total_len == 0xFFFF_FFFF_FFFF_FFFE {
            256
        } else {
            usize::try_from(total_len).unwrap_or(256).min(1_048_576)
        };
        let mut out = Vec::with_capacity(cap);
        loop {
            let chunk_len = self.read_u32_le()? as usize;
            if chunk_len == 0 {
                break;
            }
            if out.len().saturating_add(chunk_len) > MAX_TDS_MESSAGE_BYTES {
                return Err(CairnError::protocol("TDS PLP value exceeds 64 MiB limit"));
            }
            let chunk = self.take(chunk_len)?;
            out.extend_from_slice(chunk);
        }
        Ok(Some(out))
    }

    fn read_col_type(&mut self) -> CairnResult<TdsColType> {
        let tid = self.read_u8()?;
        match tid {
            0x1F => Ok(TdsColType::Null),
            0x30 => Ok(TdsColType::Int1),
            0x32 => Ok(TdsColType::Bit),
            0x34 => Ok(TdsColType::Int2),
            0x38 => Ok(TdsColType::Int4),
            0x3A => Ok(TdsColType::DateTime4),
            0x3B => Ok(TdsColType::Float4),
            0x3C => Ok(TdsColType::Money),
            0x3D => Ok(TdsColType::DateTime),
            0x3E => Ok(TdsColType::Float8),
            0x7A => Ok(TdsColType::Money4),
            0x7F => Ok(TdsColType::Int8),
            0x24 => {
                let _max_len = self.read_u8()?;
                Ok(TdsColType::Guid)
            }
            0x26 => Ok(TdsColType::IntN(self.read_u8()?)),
            0x68 => {
                let _max_len = self.read_u8()?;
                Ok(TdsColType::BitN)
            }
            0x6D => Ok(TdsColType::FloatN(self.read_u8()?)),
            0x6E => Ok(TdsColType::MoneyN(self.read_u8()?)),
            0x6F => Ok(TdsColType::DateTimeN(self.read_u8()?)),
            0x6A | 0x6C => {
                let max_len = self.read_u8()?;
                let precision = self.read_u8()?;
                let scale = self.read_u8()?;
                Ok(TdsColType::Decimal {
                    precision,
                    scale,
                    max_len,
                })
            }
            0x28 => Ok(TdsColType::Date),
            0x29 => Ok(TdsColType::Time(self.read_u8()?)),
            0x2A => Ok(TdsColType::DateTime2(self.read_u8()?)),
            0x2B => Ok(TdsColType::DateTimeOffset(self.read_u8()?)),
            0xA5 | 0xAD => {
                let max_len = self.read_u16_le()?;
                Ok(TdsColType::Binary {
                    max_len,
                    is_plp: max_len == 0xFFFF,
                })
            }
            0xA7 | 0xAF => {
                let max_len = self.read_u16_le()?;
                let _collation = self.take(5)?;
                Ok(TdsColType::Varchar {
                    max_len,
                    is_plp: max_len == 0xFFFF,
                })
            }
            0xE7 | 0xEF => {
                let max_len = self.read_u16_le()?;
                let _collation = self.take(5)?;
                Ok(TdsColType::NVarchar {
                    max_len,
                    is_plp: max_len == 0xFFFF,
                })
            }
            0xF1 => {
                let schema_present = self.read_u8()?;
                if schema_present != 0 {
                    let _db = self.read_b_varchar()?;
                    let _owner = self.read_b_varchar()?;
                    let _collection = self.read_us_varchar()?;
                }
                Ok(TdsColType::Xml)
            }
            0x22 | 0x23 | 0x63 => {
                let _max_len = self.read_u32_le()?;
                if tid != 0x22 {
                    let _collation = self.take(5)?;
                }
                let num_parts = usize::from(self.read_u8()?);
                for _ in 0..num_parts {
                    let _ = self.read_us_varchar()?;
                }
                match tid {
                    0x22 => Ok(TdsColType::LegacyImage),
                    0x23 => Ok(TdsColType::LegacyText),
                    _ => Ok(TdsColType::LegacyNText),
                }
            }
            other => Err(CairnError::protocol(format!(
                "unsupported TDS column type id: 0x{other:02x}"
            ))),
        }
    }

    fn read_cell_value(&mut self, ty: &TdsColType) -> CairnResult<TdsValue> {
        match ty {
            TdsColType::Null => Ok(TdsValue::Null),
            TdsColType::Bit => Ok(TdsValue::Bool(self.read_u8()? != 0)),
            TdsColType::BitN => match self.read_u8()? {
                0 => Ok(TdsValue::Null),
                1 => Ok(TdsValue::Bool(self.read_u8()? != 0)),
                other => Err(CairnError::protocol(format!(
                    "invalid TDS BITN length {other}"
                ))),
            },
            TdsColType::Int1 => Ok(TdsValue::I32(i32::from(self.read_u8()?))),
            TdsColType::Int2 => Ok(TdsValue::I32(i32::from(self.read_i16_le()?))),
            TdsColType::Int4 => Ok(TdsValue::I32(self.read_i32_le()?)),
            TdsColType::Int8 => Ok(TdsValue::I64(self.read_i64_le()?)),
            TdsColType::IntN(max) => match self.read_u8()? {
                0 => Ok(TdsValue::Null),
                1 => {
                    let v = i32::from(self.read_u8()?);
                    if *max > 4 {
                        Ok(TdsValue::I64(i64::from(v)))
                    } else {
                        Ok(TdsValue::I32(v))
                    }
                }
                2 => {
                    let v = i32::from(self.read_i16_le()?);
                    if *max > 4 {
                        Ok(TdsValue::I64(i64::from(v)))
                    } else {
                        Ok(TdsValue::I32(v))
                    }
                }
                4 => {
                    let v = self.read_i32_le()?;
                    if *max > 4 {
                        Ok(TdsValue::I64(i64::from(v)))
                    } else {
                        Ok(TdsValue::I32(v))
                    }
                }
                8 => Ok(TdsValue::I64(self.read_i64_le()?)),
                other => Err(CairnError::protocol(format!(
                    "invalid TDS INTN length {other}"
                ))),
            },
            TdsColType::Float4 => {
                let b = self.take(4)?;
                Ok(TdsValue::F64(f64::from(f32::from_le_bytes([
                    b[0], b[1], b[2], b[3],
                ]))))
            }
            TdsColType::Float8 => {
                let b = self.take(8)?;
                Ok(TdsValue::F64(f64::from_le_bytes([
                    b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                ])))
            }
            TdsColType::FloatN(_) => match self.read_u8()? {
                0 => Ok(TdsValue::Null),
                4 => {
                    let b = self.take(4)?;
                    Ok(TdsValue::F64(f64::from(f32::from_le_bytes([
                        b[0], b[1], b[2], b[3],
                    ]))))
                }
                8 => {
                    let b = self.take(8)?;
                    Ok(TdsValue::F64(f64::from_le_bytes([
                        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                    ])))
                }
                other => Err(CairnError::protocol(format!(
                    "invalid TDS FLTN length {other}"
                ))),
            },
            TdsColType::Money4 => {
                let raw = i64::from(self.read_i32_le()?);
                Ok(TdsValue::Text(format_scaled_i128(i128::from(raw), 4)))
            }
            TdsColType::Money => {
                let hi = self.read_i32_le()?;
                let lo = self.read_u32_le()?;
                let raw = (i64::from(hi) << 32) | i64::from(lo);
                Ok(TdsValue::Text(format_scaled_i128(i128::from(raw), 4)))
            }
            TdsColType::MoneyN(_) => match self.read_u8()? {
                0 => Ok(TdsValue::Null),
                4 => {
                    let raw = i64::from(self.read_i32_le()?);
                    Ok(TdsValue::Text(format_scaled_i128(i128::from(raw), 4)))
                }
                8 => {
                    let hi = self.read_i32_le()?;
                    let lo = self.read_u32_le()?;
                    let raw = (i64::from(hi) << 32) | i64::from(lo);
                    Ok(TdsValue::Text(format_scaled_i128(i128::from(raw), 4)))
                }
                other => Err(CairnError::protocol(format!(
                    "invalid TDS MONEYN length {other}"
                ))),
            },
            TdsColType::Decimal { scale, .. } => {
                let len = usize::from(self.read_u8()?);
                if len == 0 {
                    return Ok(TdsValue::Null);
                }
                let raw = self.take(len)?;
                let negative = raw[0] == 0;
                let mut mag = 0u128;
                for (i, &byte) in raw[1..].iter().take(16).enumerate() {
                    mag |= u128::from(byte) << (i * 8);
                }
                Ok(TdsValue::Text(format_scaled_u128(
                    negative,
                    mag,
                    usize::from(*scale),
                )))
            }
            TdsColType::Guid => match self.read_u8()? {
                0 => Ok(TdsValue::Null),
                16 => {
                    let b = self.take(16)?;
                    // SQL Server GUID uses mixed-endian (LE d1/d2/d3, BE d4).
                    let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    let d2 = u16::from_le_bytes([b[4], b[5]]);
                    let d3 = u16::from_le_bytes([b[6], b[7]]);
                    let d4 = [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]];
                    Ok(TdsValue::Text(
                        Uuid::from_fields(d1, d2, d3, &d4).hyphenated().to_string(),
                    ))
                }
                other => Err(CairnError::protocol(format!(
                    "invalid TDS GUID length {other}"
                ))),
            },
            TdsColType::Date => match self.read_u8()? {
                0 => Ok(TdsValue::Null),
                3 => {
                    let b = self.take(3)?;
                    let days = i64::from(b[0]) | (i64::from(b[1]) << 8) | (i64::from(b[2]) << 16);
                    Ok(TdsValue::Text(format_days_since_0001(days)))
                }
                other => Err(CairnError::protocol(format!(
                    "invalid TDS DATE length {other}"
                ))),
            },
            TdsColType::Time(scale) => {
                let len = usize::from(self.read_u8()?);
                if len == 0 {
                    return Ok(TdsValue::Null);
                }
                let raw = self.take(len)?;
                Ok(TdsValue::Text(format_tds_time(raw, *scale)))
            }
            TdsColType::DateTime4 => {
                let days = i64::from(self.read_u16_le()?);
                let mins = i64::from(self.read_u16_le()?);
                Ok(TdsValue::Text(format_tds_datetime4(days, mins)))
            }
            TdsColType::DateTime => {
                let days = i64::from(self.read_i32_le()?);
                let ticks = i64::from(self.read_u32_le()?);
                Ok(TdsValue::Text(format_tds_datetime(days, ticks)))
            }
            TdsColType::DateTimeN(_) => match self.read_u8()? {
                0 => Ok(TdsValue::Null),
                4 => {
                    let days = i64::from(self.read_u16_le()?);
                    let mins = i64::from(self.read_u16_le()?);
                    Ok(TdsValue::Text(format_tds_datetime4(days, mins)))
                }
                8 => {
                    let days = i64::from(self.read_i32_le()?);
                    let ticks = i64::from(self.read_u32_le()?);
                    Ok(TdsValue::Text(format_tds_datetime(days, ticks)))
                }
                other => Err(CairnError::protocol(format!(
                    "invalid TDS DATETIMN length {other}"
                ))),
            },
            TdsColType::DateTime2(scale) => {
                let len = usize::from(self.read_u8()?);
                if len == 0 {
                    return Ok(TdsValue::Null);
                }
                if len < 4 {
                    return Err(CairnError::protocol("truncated TDS DATETIME2 payload"));
                }
                let raw = self.take(len)?;
                let time_part = format_tds_time(&raw[..len - 3], *scale);
                let d = &raw[len - 3..];
                let days = i64::from(d[0]) | (i64::from(d[1]) << 8) | (i64::from(d[2]) << 16);
                let date_part = format_days_since_0001(days);
                Ok(TdsValue::Text(format!("{date_part}T{time_part}")))
            }
            TdsColType::DateTimeOffset(scale) => {
                let len = usize::from(self.read_u8()?);
                if len == 0 {
                    return Ok(TdsValue::Null);
                }
                if len < 6 {
                    return Err(CairnError::protocol("truncated TDS DATETIMEOFFSET payload"));
                }
                let raw = self.take(len)?;
                let time_part = format_tds_time(&raw[..len - 5], *scale);
                let d = &raw[len - 5..len - 2];
                let days = i64::from(d[0]) | (i64::from(d[1]) << 8) | (i64::from(d[2]) << 16);
                let date_part = format_days_since_0001(days);
                let off_mins = i16::from_le_bytes([raw[len - 2], raw[len - 1]]);
                let sign = if off_mins >= 0 { '+' } else { '-' };
                let abs_m = off_mins.unsigned_abs();
                Ok(TdsValue::Text(format!(
                    "{date_part}T{time_part}{sign}{:02}:{:02}",
                    abs_m / 60,
                    abs_m % 60
                )))
            }
            TdsColType::Binary { is_plp, .. } => {
                if *is_plp {
                    match self.read_plp_bytes()? {
                        Some(bytes) => Ok(TdsValue::Bytes(bytes)),
                        None => Ok(TdsValue::Null),
                    }
                } else {
                    let len = self.read_u16_le()?;
                    if len == 0xFFFF {
                        Ok(TdsValue::Null)
                    } else {
                        Ok(TdsValue::Bytes(self.take(usize::from(len))?.to_vec()))
                    }
                }
            }
            TdsColType::Varchar { is_plp, .. } => {
                if *is_plp {
                    match self.read_plp_bytes()? {
                        Some(bytes) => Ok(TdsValue::Text(decode_tds_varchar(&bytes))),
                        None => Ok(TdsValue::Null),
                    }
                } else {
                    let len = self.read_u16_le()?;
                    if len == 0xFFFF {
                        Ok(TdsValue::Null)
                    } else {
                        let bytes = self.take(usize::from(len))?;
                        Ok(TdsValue::Text(decode_tds_varchar(bytes)))
                    }
                }
            }
            TdsColType::NVarchar { is_plp, .. } => {
                if *is_plp {
                    match self.read_plp_bytes()? {
                        Some(bytes) => Ok(TdsValue::Text(decode_utf16le_checked(&bytes)?)),
                        None => Ok(TdsValue::Null),
                    }
                } else {
                    let len = self.read_u16_le()?;
                    if len == 0xFFFF {
                        Ok(TdsValue::Null)
                    } else {
                        let bytes = self.take(usize::from(len))?;
                        Ok(TdsValue::Text(decode_utf16le_checked(bytes)?))
                    }
                }
            }
            TdsColType::Xml => match self.read_plp_bytes()? {
                Some(bytes) => Ok(TdsValue::Text(decode_utf16le_checked(&bytes)?)),
                None => Ok(TdsValue::Null),
            },
            TdsColType::LegacyText | TdsColType::LegacyNText | TdsColType::LegacyImage => {
                let textptr_len = usize::from(self.read_u8()?);
                if textptr_len == 0 {
                    return Ok(TdsValue::Null);
                }
                let _textptr = self.take(textptr_len)?;
                let _timestamp = self.take(8)?;
                let data_len = self.read_u32_le()? as usize;
                let bytes = self.take(data_len)?;
                match ty {
                    TdsColType::LegacyImage => Ok(TdsValue::Bytes(bytes.to_vec())),
                    TdsColType::LegacyNText => Ok(TdsValue::Text(decode_utf16le_checked(bytes)?)),
                    _ => Ok(TdsValue::Text(decode_tds_varchar(bytes))),
                }
            }
        }
    }
}

fn format_scaled_i128(value: i128, scale: usize) -> String {
    format_scaled_u128(value < 0, value.unsigned_abs(), scale)
}

fn format_scaled_u128(negative: bool, mag: u128, scale: usize) -> String {
    let abs_str = mag.to_string();
    let sign = if negative && mag != 0 { "-" } else { "" };
    if scale == 0 {
        return format!("{sign}{abs_str}");
    }
    if abs_str.len() <= scale {
        let pad = scale - abs_str.len();
        format!("{sign}0.{}{abs_str}", "0".repeat(pad))
    } else {
        let split = abs_str.len() - scale;
        format!("{sign}{}.{}", &abs_str[..split], &abs_str[split..])
    }
}

fn civil_from_unix_days(unix_days: i64) -> (i64, u32, u32) {
    let z = unix_days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn format_days_since_0001(days_from_0001_01_01: i64) -> String {
    // 1970-01-01 is 719,162 days after 0001-01-01.
    let (y, m, d) = civil_from_unix_days(days_from_0001_01_01 - 719_162);
    format!("{y:04}-{m:02}-{d:02}")
}

fn format_tds_time(raw: &[u8], scale: u8) -> String {
    let mut ticks = 0u64;
    for (i, &b) in raw.iter().take(8).enumerate() {
        ticks |= u64::from(b) << (i * 8);
    }
    let scale_u = u32::from(scale.min(7));
    let divisor = 10u64.pow(scale_u);
    let total_secs = ticks / divisor;
    let frac = ticks % divisor;
    let hh = total_secs / 3600;
    let mm = (total_secs % 3600) / 60;
    let ss = total_secs % 60;
    if scale_u == 0 || frac == 0 {
        format!("{hh:02}:{mm:02}:{ss:02}")
    } else {
        let width = scale_u as usize;
        let frac_str = format!("{frac:0width$}");
        format!("{hh:02}:{mm:02}:{ss:02}.{}", frac_str.trim_end_matches('0'))
    }
}

fn format_tds_datetime4(days_since_1900: i64, mins: i64) -> String {
    // 1900-01-01 is 25,567 days before 1970-01-01.
    let (y, m, d) = civil_from_unix_days(days_since_1900 - 25_567);
    let hh = mins / 60;
    let mm = mins % 60;
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:00")
}

/// Windows-1252 (CP1252) code points for bytes `0x80..=0x9F`.
const WINDOWS_1252_80_9F: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

fn decode_windows_1252(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        let ch = if (0x80..=0x9F).contains(&b) {
            WINDOWS_1252_80_9F[usize::from(b - 0x80)]
        } else {
            char::from(b)
        };
        out.push(ch);
    }
    out
}

/// Decode single-byte TDS `VARCHAR` / `TEXT` bytes: accepts valid UTF-8 directly and falls
/// back to Windows-1252 (SQL Server's default `SQL_Latin1_General_CP1_*` code page) instead
/// of emitting U+FFFD replacement characters for valid Latin-1/Windows-1252 bytes.
fn decode_tds_varchar(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => decode_windows_1252(bytes),
    }
}

fn format_tds_datetime(days_since_1900: i64, ticks_300hz: i64) -> String {
    // Round 1/300-second ticks to the nearest millisecond (matching SQL Server DATETIME .000/.003/.007).
    let total_ms = (i128::from(ticks_300hz) * 1_000 + 150) / 300;
    let extra_days = total_ms.div_euclid(86_400_000) as i64;
    let day_ms = total_ms.rem_euclid(86_400_000) as u64;
    let (y, m, d) = civil_from_unix_days(days_since_1900 - 25_567 + extra_days);
    let total_secs = day_ms / 1_000;
    let ms = day_ms % 1_000;
    let hh = total_secs / 3600;
    let mm = (total_secs % 3600) / 60;
    let ss = total_secs % 60;
    if ms == 0 {
        format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}")
    } else {
        format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{ms:03}")
    }
}

/// Parse a complete TDS `TABULAR_RESULT (0x04)` token stream.
pub fn parse_tds_token_stream(payload: &[u8]) -> CairnResult<TdsParsedResponse> {
    let mut r = TdsReader::new(payload);
    let mut out = TdsParsedResponse::default();
    let mut active_cols: Vec<TdsColumnMeta> = Vec::new();

    while r.remaining() > 0 {
        let token = r.read_u8()?;
        match token {
            // COLMETADATA
            0x81 => {
                let count = r.read_u16_le()?;
                active_cols.clear();
                if count != 0xFFFF {
                    for _ in 0..count {
                        let _user_type = r.read_u32_le()?;
                        let flags = r.read_u16_le()?;
                        let nullable = (flags & 0x0001) != 0;
                        let col_type = r.read_col_type()?;
                        let name = r.read_b_varchar()?;
                        active_cols.push(TdsColumnMeta {
                            name,
                            nullable,
                            col_type,
                        });
                    }
                    if out.saw_result_set {
                        out.rows.clear();
                    }
                    out.columns = active_cols.clone();
                    out.saw_result_set = true;
                }
            }
            // ROW
            0xD1 => {
                let mut row = Vec::with_capacity(active_cols.len());
                for col in &active_cols {
                    row.push(r.read_cell_value(&col.col_type)?);
                }
                out.rows.push(row);
            }
            // NBCROW (Null Bitmap Compressed Row)
            0xD2 => {
                let bitmap_len = active_cols.len().div_ceil(8);
                let bitmap = r.take(bitmap_len)?.to_vec();
                let mut row = Vec::with_capacity(active_cols.len());
                for (idx, col) in active_cols.iter().enumerate() {
                    let is_null = (bitmap[idx / 8] & (1u8 << (idx % 8))) != 0;
                    if is_null {
                        row.push(TdsValue::Null);
                    } else {
                        row.push(r.read_cell_value(&col.col_type)?);
                    }
                }
                out.rows.push(row);
            }
            // DONE / DONEPROC / DONEINPROC
            0xFD..=0xFF => {
                let status = r.read_u16_le()?;
                let _cur_cmd = r.read_u16_le()?;
                let row_count = r.read_u64_le()?;
                if (status & DONE_ATTN) != 0 {
                    out.saw_attn_ack = true;
                }
                if (status & DONE_COUNT) != 0 {
                    out.rows_affected = row_count;
                }
            }
            // ERROR
            0xAA => {
                let len = usize::from(r.read_u16_le()?);
                let start = r.pos;
                let number = r.read_i32_le()?;
                let state = r.read_u8()?;
                let class = r.read_u8()?;
                let message = r.read_us_varchar()?;
                let _server = r.read_b_varchar()?;
                let _proc = r.read_b_varchar()?;
                let _line = r.read_i32_le()?;
                // Ensure cursor advances exactly `len` bytes even if server sends extra fields.
                if start + len > r.pos && start + len <= payload.len() {
                    r.pos = start + len;
                }
                out.errors.push(TdsServerError {
                    number,
                    state,
                    class,
                    message,
                });
            }
            // INFO
            0xAB => {
                let len = usize::from(r.read_u16_le()?);
                let _ = r.take(len)?;
            }
            // LOGINACK
            0xAD => {
                let len = usize::from(r.read_u16_le()?);
                let start = r.pos;
                let _interface = r.read_u8()?;
                let _tds_ver = r.take(4)?;
                let prog_name = r.read_b_varchar()?;
                let ver = r.take(4)?;
                let build = u16::from_be_bytes([ver[2], ver[3]]);
                out.server_version = Some(format!("{prog_name} {}.{}.{build}", ver[0], ver[1]));
                if start + len > r.pos && start + len <= payload.len() {
                    r.pos = start + len;
                }
            }
            // ENVCHANGE
            0xE3 => {
                let len = usize::from(r.read_u16_le()?);
                let chunk = r.take(len)?;
                if let Some(&env_type) = chunk.first() {
                    let mut er = TdsReader::new(&chunk[1..]);
                    match env_type {
                        // Database changed
                        1 => {
                            if let Ok(new_db) = er.read_b_varchar() {
                                if !new_db.is_empty() {
                                    out.current_database = Some(new_db);
                                }
                            }
                        }
                        // Packet size changed
                        4 => {
                            if let Ok(new_sz) = er.read_b_varchar() {
                                if let Ok(parsed) = new_sz.parse::<usize>() {
                                    out.negotiated_packet_size = Some(parsed.clamp(512, 32_768));
                                }
                            }
                        }
                        // BeginTransaction (8) / CommitTransaction (9) / RollbackTransaction (10)
                        8 => {
                            if let Ok(blen) = er.read_u8() {
                                if blen == 8 {
                                    if let Ok(desc) = er.read_u64_le() {
                                        out.tx_descriptor = Some(desc);
                                    }
                                }
                            }
                        }
                        9 | 10 => {
                            out.tx_descriptor = Some(0);
                        }
                        _ => {}
                    }
                }
            }
            // FEATUREEXTACK
            0xAE => loop {
                let feat_id = r.read_u8()?;
                if feat_id == 0xFF {
                    break;
                }
                let feat_len = r.read_u32_le()? as usize;
                let _ = r.take(feat_len)?;
            },
            // ORDER (0xA9), COLINFO (0xA5), TABNAME (0xA4), SSPI (0xED)
            0xA9 | 0xA5 | 0xA4 | 0xED => {
                let len = usize::from(r.read_u16_le()?);
                let _ = r.take(len)?;
            }
            // RETURNSTATUS (0x79)
            0x79 => {
                let _ = r.read_i32_le()?;
            }
            // RETURNVALUE (0xAC)
            0xAC => {
                let _param_ord = r.read_u16_le()?;
                let _param_name = r.read_b_varchar()?;
                let _status = r.read_u8()?;
                let _user_type = r.read_u32_le()?;
                let _flags = r.read_u16_le()?;
                let col_type = r.read_col_type()?;
                let _ = r.read_cell_value(&col_type)?;
            }
            other => {
                return Err(CairnError::protocol(format!(
                    "unsupported TDS token 0x{other:02x} at offset {}",
                    r.pos.saturating_sub(1)
                )));
            }
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tds_varchar_decodes_windows_1252_and_utf8_cleanly() {
        // Windows-1252 bytes: € (0x80), smart quotes “ (0x93) / ” (0x94), é (0xE9), — (0x97), ü (0xFC)
        let cp1252: &[u8] = &[
            0x80, b'1', b'0', b' ', 0x93, b'c', b'a', b'f', 0xE9, 0x94, b' ', 0x97, b' ', 0xFC,
        ];
        assert_eq!(decode_tds_varchar(cp1252), "€10 “café” — ü");

        // Valid UTF-8 (SQL Server 2019+ *_UTF8 collation) stays intact
        assert_eq!(
            decode_tds_varchar("日本語テスト".as_bytes()),
            "日本語テスト"
        );

        // End-to-end TDS token stream with VARCHAR (0xA7) column carrying Windows-1252 bytes
        let mut payload = Vec::new();
        payload.push(0x81); // COLMETADATA
        payload.extend_from_slice(&1u16.to_le_bytes()); // 1 col
        payload.extend_from_slice(&0u32.to_le_bytes()); // user_type
        payload.extend_from_slice(&0x0001u16.to_le_bytes()); // nullable
        payload.push(0xA7); // BIGVARCHR
        payload.extend_from_slice(&100u16.to_le_bytes()); // max_len
        payload.extend_from_slice(&[0x09, 0x04, 0xD0, 0x00, 0x34]); // SQL_Latin1_General_CP1_CI_AS
        payload.push(1); // name len = 1 char
        payload.extend_from_slice(&encode_utf16le("s"));
        payload.push(0xD1); // ROW
        payload.extend_from_slice(&(cp1252.len() as u16).to_le_bytes());
        payload.extend_from_slice(cp1252);

        let parsed = parse_tds_token_stream(&payload).unwrap();
        assert_eq!(parsed.rows.len(), 1);
        match &parsed.rows[0][0] {
            TdsValue::Text(s) => assert_eq!(s, "€10 “café” — ü"),
            other => panic!("expected TdsValue::Text, got: {other:?}"),
        }
    }

    #[test]
    fn tds_datetime_rounds_300hz_ticks_accurately_to_nearest_millisecond() {
        // 1970-01-01 is 25,567 days after 1900-01-01
        assert_eq!(format_tds_datetime(25_567, 0), "1970-01-01T00:00:00");
        assert_eq!(format_tds_datetime(25_567, 1), "1970-01-01T00:00:00.003");
        // 2/300 s = 6.666... ms -> MUST round to .007, not truncate to .006
        assert_eq!(format_tds_datetime(25_567, 2), "1970-01-01T00:00:00.007");
        assert_eq!(format_tds_datetime(25_567, 3), "1970-01-01T00:00:00.010");
        assert_eq!(format_tds_datetime(25_567, 299), "1970-01-01T00:00:00.997");
        // SQL Server maximum time of day: 25,919,999 ticks = 23:59:59.997
        assert_eq!(
            format_tds_datetime(25_567, 25_919_999),
            "1970-01-01T23:59:59.997"
        );
        // Rollover at 25,920,000 ticks advances cleanly to next day
        assert_eq!(
            format_tds_datetime(25_567, 25_920_000),
            "1970-01-02T00:00:00"
        );
    }
}
