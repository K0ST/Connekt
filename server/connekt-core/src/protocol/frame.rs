use crate::error::{ConnektError, Result};
use bytes::{BufMut, Bytes, BytesMut};
use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Frame magic bytes: ASCII `"CK"`.
pub const MAGIC: [u8; 2] = *b"CK";
/// Current wire protocol version.
pub const PROTOCOL_VERSION: u8 = 1;
/// Fixed binary header length in bytes.
pub const FIXED_HEADER_LEN: usize = 19;
/// Default maximum payload length per single frame (16 MiB).
pub const DEFAULT_MAX_PAYLOAD_LEN: usize = 16 * 1024 * 1024;
/// Flag bit indicating an error response on `RESP` frames.
pub const FLAG_IS_ERROR: u8 = 0x01;

/// Frame type identifiers defined in `docs/protocol.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameType {
    Hello = 0x01,
    HelloAck = 0x02,
    Ping = 0x03,
    Pong = 0x04,
    PeerList = 0x05,
    Data = 0x10,
    Req = 0x11,
    Resp = 0x12,
    StreamOpen = 0x20,
    StreamChunk = 0x21,
    StreamClose = 0x22,
}

impl TryFrom<u8> for FrameType {
    type Error = ConnektError;

    fn try_from(value: u8) -> Result<Self> {
        match value {
            0x01 => Ok(Self::Hello),
            0x02 => Ok(Self::HelloAck),
            0x03 => Ok(Self::Ping),
            0x04 => Ok(Self::Pong),
            0x05 => Ok(Self::PeerList),
            0x10 => Ok(Self::Data),
            0x11 => Ok(Self::Req),
            0x12 => Ok(Self::Resp),
            0x20 => Ok(Self::StreamOpen),
            0x21 => Ok(Self::StreamChunk),
            0x22 => Ok(Self::StreamClose),
            other => Err(ConnektError::Protocol(format!(
                "unknown frame type: 0x{other:02x}"
            ))),
        }
    }
}

/// Wire protocol frame (19-byte fixed header + UTF-8 JSON header + opaque payload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub version: u8,
    pub frame_type: FrameType,
    pub flags: u8,
    pub req_id: u32,
    pub stream_id: u32,
    pub header: Bytes,
    pub payload: Bytes,
}

impl Frame {
    /// Creates a new frame with default version, flags = 0, req_id = 0, stream_id = 0.
    pub fn new(frame_type: FrameType) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            frame_type,
            flags: 0,
            req_id: 0,
            stream_id: 0,
            header: Bytes::new(),
            payload: Bytes::new(),
        }
    }

    /// Creates a frame with a JSON-serialized header and raw payload bytes.
    pub fn with_json_header<T: Serialize>(
        frame_type: FrameType,
        header: &T,
        payload: impl Into<Bytes>,
    ) -> Result<Self> {
        let header_bytes = serde_json::to_vec(header)?;
        if header_bytes.len() > u16::MAX as usize {
            return Err(ConnektError::Protocol(format!(
                "header length {} exceeds maximum {}",
                header_bytes.len(),
                u16::MAX
            )));
        }
        Ok(Self {
            version: PROTOCOL_VERSION,
            frame_type,
            flags: 0,
            req_id: 0,
            stream_id: 0,
            header: Bytes::from(header_bytes),
            payload: payload.into(),
        })
    }

    pub fn with_req_id(mut self, req_id: u32) -> Self {
        self.req_id = req_id;
        self
    }

    pub fn with_stream_id(mut self, stream_id: u32) -> Self {
        self.stream_id = stream_id;
        self
    }

    pub fn with_flags(mut self, flags: u8) -> Self {
        self.flags = flags;
        self
    }

    pub fn is_error(&self) -> bool {
        (self.flags & FLAG_IS_ERROR) != 0
    }

    /// Parses the UTF-8 JSON header into the target type.
    pub fn parse_header<T: DeserializeOwned>(&self) -> Result<T> {
        if self.header.is_empty() {
            return Err(ConnektError::Protocol("missing JSON header".into()));
        }
        Ok(serde_json::from_slice(&self.header)?)
    }

    /// Encodes the frame into wire bytes.
    pub fn encode(&self) -> Result<Bytes> {
        self.encode_with_limit(DEFAULT_MAX_PAYLOAD_LEN)
    }

    /// Encodes the frame into wire bytes with an explicit maximum payload limit.
    pub fn encode_with_limit(&self, max_payload_len: usize) -> Result<Bytes> {
        if self.header.len() > u16::MAX as usize {
            return Err(ConnektError::Protocol(format!(
                "header length {} exceeds u16::MAX",
                self.header.len()
            )));
        }
        if self.payload.len() > max_payload_len {
            return Err(ConnektError::Protocol(format!(
                "payload length {} exceeds limit {}",
                self.payload.len(),
                max_payload_len
            )));
        }

        let total_len = FIXED_HEADER_LEN + self.header.len() + self.payload.len();
        let mut buf = BytesMut::with_capacity(total_len);
        buf.put_slice(&MAGIC);
        buf.put_u8(self.version);
        buf.put_u8(self.frame_type as u8);
        buf.put_u8(self.flags);
        buf.put_u32(self.req_id);
        buf.put_u32(self.stream_id);
        buf.put_u16(self.header.len() as u16);
        buf.put_u32(self.payload.len() as u32);
        buf.put_slice(&self.header);
        buf.put_slice(&self.payload);
        Ok(buf.freeze())
    }

    /// Decodes a complete frame from a contiguous byte slice (e.g. a WebSocket binary message).
    pub fn decode(data: &[u8]) -> Result<Self> {
        Self::decode_with_limit(data, DEFAULT_MAX_PAYLOAD_LEN)
    }

    /// Decodes a complete frame from a contiguous byte slice with an explicit payload limit.
    pub fn decode_with_limit(data: &[u8], max_payload_len: usize) -> Result<Self> {
        if data.len() < FIXED_HEADER_LEN {
            return Err(ConnektError::Protocol(format!(
                "frame too short: {} < {}",
                data.len(),
                FIXED_HEADER_LEN
            )));
        }

        let fixed = parse_fixed_header(&data[..FIXED_HEADER_LEN], max_payload_len)?;
        let expected_len = FIXED_HEADER_LEN + fixed.header_len + fixed.payload_len;
        if data.len() != expected_len {
            return Err(ConnektError::Protocol(format!(
                "frame length mismatch: got {}, expected {}",
                data.len(),
                expected_len
            )));
        }

        let header_end = FIXED_HEADER_LEN + fixed.header_len;
        let header = Bytes::copy_from_slice(&data[FIXED_HEADER_LEN..header_end]);
        let payload = Bytes::copy_from_slice(&data[header_end..expected_len]);

        Ok(Self {
            version: fixed.version,
            frame_type: fixed.frame_type,
            flags: fixed.flags,
            req_id: fixed.req_id,
            stream_id: fixed.stream_id,
            header,
            payload,
        })
    }
}

struct ParsedFixedHeader {
    version: u8,
    frame_type: FrameType,
    flags: u8,
    req_id: u32,
    stream_id: u32,
    header_len: usize,
    payload_len: usize,
}

fn parse_fixed_header(raw: &[u8], max_payload_len: usize) -> Result<ParsedFixedHeader> {
    if raw[0..2] != MAGIC {
        return Err(ConnektError::Protocol(format!(
            "invalid magic: {:02x} {:02x}",
            raw[0], raw[1]
        )));
    }
    let version = raw[2];
    if version != PROTOCOL_VERSION {
        return Err(ConnektError::Protocol(format!(
            "unsupported protocol version: {version}"
        )));
    }
    let frame_type = FrameType::try_from(raw[3])?;
    let flags = raw[4];
    let req_id = u32::from_be_bytes([raw[5], raw[6], raw[7], raw[8]]);
    let stream_id = u32::from_be_bytes([raw[9], raw[10], raw[11], raw[12]]);
    let header_len = u16::from_be_bytes([raw[13], raw[14]]) as usize;
    let payload_len = u32::from_be_bytes([raw[15], raw[16], raw[17], raw[18]]) as usize;

    if payload_len > max_payload_len {
        return Err(ConnektError::Protocol(format!(
            "payload length {payload_len} exceeds max limit {max_payload_len}"
        )));
    }

    Ok(ParsedFixedHeader {
        version,
        frame_type,
        flags,
        req_id,
        stream_id,
        header_len,
        payload_len,
    })
}

/// Reads a single frame from an async byte stream.
/// Returns `Ok(None)` on clean EOF at a frame boundary.
pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_payload_len: usize,
) -> Result<Option<Frame>> {
    let mut fixed_buf = [0u8; FIXED_HEADER_LEN];
    let mut read_so_far = 0usize;
    while read_so_far < FIXED_HEADER_LEN {
        let n = reader.read(&mut fixed_buf[read_so_far..]).await?;
        if n == 0 {
            if read_so_far == 0 {
                return Ok(None);
            }
            return Err(ConnektError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "truncated frame header",
            )));
        }
        read_so_far += n;
    }

    let fixed = parse_fixed_header(&fixed_buf, max_payload_len)?;

    let mut header = vec![0u8; fixed.header_len];
    if fixed.header_len > 0 {
        reader.read_exact(&mut header).await?;
    }

    let mut payload = vec![0u8; fixed.payload_len];
    if fixed.payload_len > 0 {
        reader.read_exact(&mut payload).await?;
    }

    Ok(Some(Frame {
        version: fixed.version,
        frame_type: fixed.frame_type,
        flags: fixed.flags,
        req_id: fixed.req_id,
        stream_id: fixed.stream_id,
        header: Bytes::from(header),
        payload: Bytes::from(payload),
    }))
}

/// Writes a single frame to an async byte stream and flushes.
pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, frame: &Frame) -> Result<()> {
    let encoded = frame.encode()?;
    writer.write_all(&encoded).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::RouteHeader;
    use std::io::Cursor;

    #[test]
    fn golden_test_vector_matches_spec() {
        let expected_hex = concat!(
            "434b",
            "01",
            "10",
            "00",
            "00000000",
            "00000000",
            "002a",
            "00000005",
            "7b22737263223a227063222c22647374223a22646576312f61707041222c226368223a2270696e67227d",
            "68656c6c6f"
        );

        let header = RouteHeader {
            src: "pc".into(),
            dst: "dev1/appA".into(),
            dsts: Vec::new(),
            ch: "ping".into(),
            meta: Default::default(),
            err_code: None,
            err_msg: None,
        };
        let frame = Frame::with_json_header(FrameType::Data, &header, Bytes::from_static(b"hello"))
            .expect("create frame");

        let encoded = frame.encode().expect("encode");
        assert_eq!(encoded.len(), 66);
        let actual_hex: String = encoded.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(actual_hex, expected_hex);

        let decoded = Frame::decode(&encoded).expect("decode");
        assert_eq!(decoded, frame);
        let parsed: RouteHeader = decoded.parse_header().expect("parse header");
        assert_eq!(parsed, header);
    }

    #[tokio::test]
    async fn async_stream_roundtrip_and_eof() {
        let f1 = Frame::new(FrameType::Ping);
        let f2 = Frame::new(FrameType::Req)
            .with_req_id(42)
            .with_flags(FLAG_IS_ERROR);

        let mut wire = Vec::new();
        write_frame(&mut wire, &f1).await.unwrap();
        write_frame(&mut wire, &f2).await.unwrap();

        let mut cursor = Cursor::new(wire);
        let r1 = read_frame(&mut cursor, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .unwrap()
            .unwrap();
        let r2 = read_frame(&mut cursor, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .unwrap()
            .unwrap();
        let r3 = read_frame(&mut cursor, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .unwrap();

        assert_eq!(r1, f1);
        assert_eq!(r2, f2);
        assert!(r2.is_error());
        assert!(r3.is_none());
    }

    #[test]
    fn rejects_invalid_magic_version_and_oversize() {
        let mut bad = Frame::new(FrameType::Ping).encode().unwrap().to_vec();
        bad[0] = b'X';
        assert!(Frame::decode(&bad).is_err());

        let mut bad_ver = Frame::new(FrameType::Ping).encode().unwrap().to_vec();
        bad_ver[2] = 99;
        assert!(Frame::decode(&bad_ver).is_err());

        let big = Frame {
            payload: Bytes::from(vec![0u8; 64]),
            ..Frame::new(FrameType::Data)
        };
        let encoded = big.encode().unwrap();
        assert!(Frame::decode_with_limit(&encoded, 32).is_err());
    }
}
