use crate::error::{ConnektError, Result};
use bytes::{BufMut, Bytes, BytesMut};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::io::IoSlice;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Frame magic bytes: ASCII `"CK"`.
pub const MAGIC: [u8; 2] = *b"CK";
/// Current wire protocol version.
pub const PROTOCOL_VERSION: u8 = 1;
/// Fixed binary header length in bytes.
pub const FIXED_HEADER_LEN: usize = 19;
/// Optional 8-byte Big-Endian session sequence number present when `FLAG_HAS_SEQ` is set.
pub const SEQ_FIELD_LEN: usize = 8;
/// Default maximum payload length per single frame (16 MiB).
pub const DEFAULT_MAX_PAYLOAD_LEN: usize = 16 * 1024 * 1024;
/// Flag bit indicating an error response on `RESP` / `STREAM_CLOSE` frames.
pub const FLAG_IS_ERROR: u8 = 0x01;
/// Flag bit indicating an 8-byte Big-Endian session `seq` immediately follows the 19-byte header.
pub const FLAG_HAS_SEQ: u8 = 0x02;

/// Frame type identifiers defined in `docs/protocol.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameType {
    Hello = 0x01,
    HelloAck = 0x02,
    Ping = 0x03,
    Pong = 0x04,
    PeerList = 0x05,
    Ack = 0x06,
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
            0x06 => Ok(Self::Ack),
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

/// Wire protocol frame (19-byte fixed header + optional 8-byte seq + UTF-8 JSON header + payload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub version: u8,
    pub frame_type: FrameType,
    pub flags: u8,
    pub req_id: u32,
    pub stream_id: u32,
    pub seq: u64,
    pub header: Bytes,
    pub payload: Bytes,
}

impl Frame {
    /// Encoded protocol bytes, excluding lower-layer framing such as WebSocket or USB.
    pub(crate) fn wire_len(&self) -> u64 {
        (FIXED_HEADER_LEN
            + if self.has_seq() { SEQ_FIELD_LEN } else { 0 }
            + self.header.len()
            + self.payload.len()) as u64
    }

    /// Creates a new frame with default version, flags = 0, req_id = 0, stream_id = 0, seq = 0.
    pub fn new(frame_type: FrameType) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            frame_type,
            flags: 0,
            req_id: 0,
            stream_id: 0,
            seq: 0,
            header: Bytes::new(),
            payload: Bytes::new(),
        }
    }

    /// Creates a 27-byte cumulative session `ACK` control frame carrying `ack_seq` on Lane 0.
    pub fn ack(ack_seq: u64) -> Self {
        Self::ack_for_stream(0, ack_seq)
    }

    /// Creates a 27-byte cumulative `ACK` frame for a specific sequence domain
    /// (`stream_id == 0` for Lane 0 control/DATA/REQ/RESP, `stream_id > 0` for that stream).
    pub fn ack_for_stream(stream_id: u32, ack_seq: u64) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            frame_type: FrameType::Ack,
            flags: 0,
            req_id: 0,
            stream_id,
            seq: 0,
            header: Bytes::new(),
            payload: Bytes::copy_from_slice(&ack_seq.to_be_bytes()),
        }
    }

    /// Parses `ack_seq` from an `ACK` frame payload.
    pub fn ack_seq(&self) -> Option<u64> {
        if self.frame_type != FrameType::Ack || self.payload.len() != SEQ_FIELD_LEN {
            return None;
        }
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&self.payload);
        Some(u64::from_be_bytes(bytes))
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
            seq: 0,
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

    /// Attaches a monotonic session sequence number and sets `FLAG_HAS_SEQ`.
    pub fn with_seq(mut self, seq: u64) -> Self {
        self.seq = seq;
        if seq > 0 {
            self.flags |= FLAG_HAS_SEQ;
        } else {
            self.flags &= !FLAG_HAS_SEQ;
        }
        self
    }

    pub fn is_error(&self) -> bool {
        (self.flags & FLAG_IS_ERROR) != 0
    }

    pub fn has_seq(&self) -> bool {
        (self.flags & FLAG_HAS_SEQ) != 0 || self.seq > 0
    }

    /// Returns `true` for business frames that participate in reliable session sequencing/replay.
    pub fn is_reliable_business_frame(&self) -> bool {
        matches!(
            self.frame_type,
            FrameType::Data
                | FrameType::Req
                | FrameType::Resp
                | FrameType::StreamOpen
                | FrameType::StreamChunk
                | FrameType::StreamClose
        )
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
        let mut prefix = [0; FIXED_HEADER_LEN + SEQ_FIELD_LEN];
        let prefix = self.write_prefix(&mut prefix, max_payload_len)?;
        let mut buf =
            BytesMut::with_capacity(prefix.len() + self.header.len() + self.payload.len());
        buf.put_slice(prefix);
        buf.put_slice(&self.header);
        buf.put_slice(&self.payload);
        Ok(buf.freeze())
    }

    // WebSockets need a contiguous message. TCP can send this prefix and the
    // two existing buffers directly, using exactly the same wire format.
    fn write_prefix<'a>(
        &self,
        prefix: &'a mut [u8; FIXED_HEADER_LEN + SEQ_FIELD_LEN],
        max_payload_len: usize,
    ) -> Result<&'a [u8]> {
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

        let has_seq = self.has_seq();
        let wire_flags = if has_seq {
            self.flags | FLAG_HAS_SEQ
        } else {
            self.flags
        };
        let mut buf = &mut prefix[..];
        buf.put_slice(&MAGIC);
        buf.put_u8(self.version);
        buf.put_u8(self.frame_type as u8);
        buf.put_u8(wire_flags);
        buf.put_u32(self.req_id);
        buf.put_u32(self.stream_id);
        buf.put_u16(self.header.len() as u16);
        buf.put_u32(self.payload.len() as u32);
        if has_seq {
            buf.put_u64(self.seq);
        }
        let len = FIXED_HEADER_LEN + if has_seq { SEQ_FIELD_LEN } else { 0 };
        Ok(&prefix[..len])
    }

    /// Decodes a complete frame from a contiguous byte slice (e.g. a WebSocket binary message).
    pub fn decode(data: &[u8]) -> Result<Self> {
        Self::decode_with_limit(data, DEFAULT_MAX_PAYLOAD_LEN)
    }

    /// Decodes a complete frame from a contiguous byte slice with an explicit payload limit.
    pub fn decode_with_limit(data: &[u8], max_payload_len: usize) -> Result<Self> {
        Self::decode_parts(data, max_payload_len, |range| {
            Bytes::copy_from_slice(&data[range])
        })
    }

    /// Decode an owned WebSocket message without copying the header or payload.
    pub fn decode_bytes_with_limit(data: Bytes, max_payload_len: usize) -> Result<Self> {
        Self::decode_parts(&data, max_payload_len, |range| data.slice(range))
    }

    fn decode_parts(
        data: &[u8],
        max_payload_len: usize,
        slice: impl Fn(std::ops::Range<usize>) -> Bytes,
    ) -> Result<Self> {
        if data.len() < FIXED_HEADER_LEN {
            return Err(ConnektError::Protocol(format!(
                "frame too short: {} < {}",
                data.len(),
                FIXED_HEADER_LEN
            )));
        }

        let fixed = parse_fixed_header(&data[..FIXED_HEADER_LEN], max_payload_len)?;
        let has_seq = (fixed.flags & FLAG_HAS_SEQ) != 0;
        let seq_extra = if has_seq { SEQ_FIELD_LEN } else { 0 };
        let expected_len = FIXED_HEADER_LEN + seq_extra + fixed.header_len + fixed.payload_len;
        if data.len() != expected_len {
            return Err(ConnektError::Protocol(format!(
                "frame length mismatch: got {}, expected {}",
                data.len(),
                expected_len
            )));
        }

        let seq = if has_seq {
            let mut s = [0u8; 8];
            s.copy_from_slice(&data[FIXED_HEADER_LEN..FIXED_HEADER_LEN + SEQ_FIELD_LEN]);
            u64::from_be_bytes(s)
        } else {
            0
        };
        let header_start = FIXED_HEADER_LEN + seq_extra;
        let header_end = header_start + fixed.header_len;
        let header = slice(header_start..header_end);
        let payload = slice(header_end..expected_len);

        Ok(Self {
            version: fixed.version,
            frame_type: fixed.frame_type,
            flags: fixed.flags,
            req_id: fixed.req_id,
            stream_id: fixed.stream_id,
            seq,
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

    let seq = if (fixed.flags & FLAG_HAS_SEQ) != 0 {
        let mut seq_buf = [0u8; SEQ_FIELD_LEN];
        reader.read_exact(&mut seq_buf).await?;
        u64::from_be_bytes(seq_buf)
    } else {
        0
    };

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
        seq,
        header: Bytes::from(header),
        payload: Bytes::from(payload),
    }))
}

/// Writes a single frame to an async byte stream and flushes.
pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, frame: &Frame) -> Result<()> {
    if writer.is_write_vectored() {
        let mut prefix = [0; FIXED_HEADER_LEN + SEQ_FIELD_LEN];
        let prefix = frame.write_prefix(&mut prefix, DEFAULT_MAX_PAYLOAD_LEN)?;
        let mut buffers = [
            IoSlice::new(prefix),
            IoSlice::new(&frame.header),
            IoSlice::new(&frame.payload),
        ];
        let mut remaining = &mut buffers[..];
        while !remaining.is_empty() {
            let written = writer.write_vectored(remaining).await?;
            if written == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into());
            }
            IoSlice::advance_slices(&mut remaining, written);
        }
    } else {
        writer.write_all(&frame.encode()?).await?;
    }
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

    #[tokio::test]
    async fn vectored_writes_resume_after_partial_prefix_header_and_payload() {
        let (mut tx, mut rx) = tokio::io::duplex(5);
        assert!(tx.is_write_vectored());
        let frame =
            Frame::with_json_header(FrameType::Data, &"header", Bytes::from_static(b"payload"))
                .unwrap()
                .with_seq(7);
        for frame in [frame, Frame::new(FrameType::Ping), Frame::ack(1)] {
            let (sent, received) = tokio::join!(
                write_frame(&mut tx, &frame),
                read_frame(&mut rx, DEFAULT_MAX_PAYLOAD_LEN),
            );
            sent.unwrap();
            assert_eq!(received.unwrap(), Some(frame));
        }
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

    #[tokio::test]
    async fn sequenced_frame_and_ack_roundtrip() {
        let header = RouteHeader {
            src: "pc".into(),
            dst: "dev1/appA".into(),
            dsts: Vec::new(),
            ch: "sync".into(),
            meta: Default::default(),
            err_code: None,
            err_msg: None,
        };
        let seq_frame = Frame::with_json_header(FrameType::Data, &header, Bytes::from_static(b"abc"))
            .unwrap()
            .with_seq(0x0102_0304_0506_0708);
        assert!(seq_frame.has_seq());

        let encoded = seq_frame.encode().unwrap();
        // 19 fixed + 8 seq + header + 3 payload
        assert_eq!(encoded.len(), FIXED_HEADER_LEN + SEQ_FIELD_LEN + seq_frame.header.len() + 3);
        let decoded = Frame::decode(&encoded).unwrap();
        assert_eq!(decoded, seq_frame);
        assert_eq!(decoded.seq, 0x0102_0304_0506_0708);

        let owned = Frame::decode_bytes_with_limit(encoded.clone(), 3).unwrap();
        assert_eq!(owned, seq_frame);
        assert_eq!(
            owned.header.as_ptr(),
            encoded[FIXED_HEADER_LEN + SEQ_FIELD_LEN..].as_ptr()
        );
        assert_eq!(
            owned.payload.as_ptr(),
            encoded[encoded.len() - 3..].as_ptr()
        );
        assert!(Frame::decode_bytes_with_limit(encoded, 2).is_err());

        let ack = Frame::ack(42);
        assert_eq!(ack.ack_seq(), Some(42));
        let ack_wire = ack.encode().unwrap();
        assert_eq!(ack_wire.len(), FIXED_HEADER_LEN + SEQ_FIELD_LEN);
        let ack_dec = Frame::decode(&ack_wire).unwrap();
        assert_eq!(ack_dec.ack_seq(), Some(42));

        let mut buf = Vec::new();
        write_frame(&mut buf, &seq_frame).await.unwrap();
        write_frame(&mut buf, &ack).await.unwrap();
        let mut cur = Cursor::new(buf);
        let r1 = read_frame(&mut cur, DEFAULT_MAX_PAYLOAD_LEN).await.unwrap().unwrap();
        let r2 = read_frame(&mut cur, DEFAULT_MAX_PAYLOAD_LEN).await.unwrap().unwrap();
        assert_eq!(r1, seq_frame);
        assert_eq!(r2.ack_seq(), Some(42));
    }
}
