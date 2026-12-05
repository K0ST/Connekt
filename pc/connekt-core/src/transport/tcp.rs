use crate::error::Result;
use crate::protocol::{read_frame, write_frame, Frame, DEFAULT_MAX_PAYLOAD_LEN};
use crate::transport::{ConnectionMeta, FrameReader, FrameWriter, InboundConnection};
use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

/// `FrameReader` implementation backed by a TCP stream's read half.
pub struct TcpFrameReader {
    reader: OwnedReadHalf,
    max_payload_len: usize,
}

impl TcpFrameReader {
    pub fn new(reader: OwnedReadHalf, max_payload_len: usize) -> Self {
        Self {
            reader,
            max_payload_len,
        }
    }
}

#[async_trait]
impl FrameReader for TcpFrameReader {
    async fn read_frame(&mut self) -> Result<Option<Frame>> {
        read_frame(&mut self.reader, self.max_payload_len).await
    }
}

/// `FrameWriter` implementation backed by a TCP stream's write half.
pub struct TcpFrameWriter {
    writer: OwnedWriteHalf,
}

impl TcpFrameWriter {
    pub fn new(writer: OwnedWriteHalf) -> Self {
        Self { writer }
    }
}

#[async_trait]
impl FrameWriter for TcpFrameWriter {
    async fn write_frame(&mut self, frame: &Frame) -> Result<()> {
        write_frame(&mut self.writer, frame).await
    }

    async fn close(&mut self) -> Result<()> {
        let _ = self.writer.shutdown().await;
        Ok(())
    }
}

/// Wraps a connected `TcpStream` into an `InboundConnection` with `TCP_NODELAY` enabled.
pub fn into_tcp_frame_connection(
    stream: TcpStream,
    meta: ConnectionMeta,
    disconnect: CancellationToken,
) -> InboundConnection {
    let _ = stream.set_nodelay(true);
    let (read_half, write_half) = stream.into_split();
    InboundConnection {
        meta,
        reader: Box::new(TcpFrameReader::new(read_half, DEFAULT_MAX_PAYLOAD_LEN)),
        writer: Box::new(TcpFrameWriter::new(write_half)),
        disconnect,
    }
}
