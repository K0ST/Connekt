use crate::error::Result;
use crate::protocol::{read_frame, write_frame, Frame, DEFAULT_MAX_PAYLOAD_LEN};
use crate::transport::{ConnectionMeta, FrameReader, FrameWriter, InboundConnection};
use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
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

/// Generic `FrameReader` backed by any `AsyncRead + Unpin + Send + 'static` stream half,
/// with an optional drop guard for releasing transport-specific resources (e.g. usbmux port slots).
pub struct StreamFrameReader<R: AsyncRead + Unpin + Send + 'static> {
    reader: R,
    max_payload_len: usize,
    _on_drop: Option<Box<dyn Send + 'static>>,
}

impl<R: AsyncRead + Unpin + Send + 'static> StreamFrameReader<R> {
    pub fn new(reader: R, max_payload_len: usize, on_drop: Option<Box<dyn Send + 'static>>) -> Self {
        Self {
            reader,
            max_payload_len,
            _on_drop: on_drop,
        }
    }
}

#[async_trait]
impl<R: AsyncRead + Unpin + Send + 'static> FrameReader for StreamFrameReader<R> {
    async fn read_frame(&mut self) -> Result<Option<Frame>> {
        read_frame(&mut self.reader, self.max_payload_len).await
    }
}

/// Generic `FrameWriter` backed by any `AsyncWrite + Unpin + Send + 'static` stream half.
pub struct StreamFrameWriter<W: AsyncWrite + Unpin + Send + 'static> {
    writer: W,
}

impl<W: AsyncWrite + Unpin + Send + 'static> StreamFrameWriter<W> {
    pub fn new(writer: W) -> Self {
        Self { writer }
    }
}

#[async_trait]
impl<W: AsyncWrite + Unpin + Send + 'static> FrameWriter for StreamFrameWriter<W> {
    async fn write_frame(&mut self, frame: &Frame) -> Result<()> {
        write_frame(&mut self.writer, frame).await
    }

    async fn close(&mut self) -> Result<()> {
        let _ = self.writer.shutdown().await;
        Ok(())
    }
}

/// Wraps any bidirectional async stream (e.g. Unix domain socket `usbmuxd` tunnel or TCP stream)
/// into an `InboundConnection`.
pub fn into_stream_frame_connection<S>(
    stream: S,
    meta: ConnectionMeta,
    disconnect: CancellationToken,
    on_drop: Option<Box<dyn Send + 'static>>,
) -> InboundConnection
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (read_half, write_half): (ReadHalf<S>, WriteHalf<S>) = tokio::io::split(stream);
    InboundConnection {
        meta,
        reader: Box::new(StreamFrameReader::new(
            read_half,
            DEFAULT_MAX_PAYLOAD_LEN,
            on_drop,
        )),
        writer: Box::new(StreamFrameWriter::new(write_half)),
        disconnect,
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
