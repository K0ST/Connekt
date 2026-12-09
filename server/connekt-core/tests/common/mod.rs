#![allow(dead_code)]

use async_trait::async_trait;
use bytes::Bytes;
use connekt_hub::error::{ConnektError, Result};
use connekt_hub::protocol::{
    read_frame, write_frame, Frame, FrameType, HelloAckHeader, HelloHeader, RouteHeader,
    TransportKind, CAP_RELIABLE_FAILOVER, DEFAULT_MAX_PAYLOAD_LEN,
};
use connekt_hub::transport::{ConnectionMeta, FrameReader, FrameWriter, InboundConnection};
use connekt_hub::{ConnektHub, StreamMeta};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{duplex, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub struct DuplexReader(pub ReadHalf<DuplexStream>);

#[async_trait]
impl FrameReader for DuplexReader {
    async fn read_frame(&mut self) -> Result<Option<Frame>> {
        read_frame(&mut self.0, DEFAULT_MAX_PAYLOAD_LEN).await
    }
}

/// Fault-injectable server-side `FrameWriter` supporting:
/// - silent blackholing after `blackhole_after` sequenced frames (USB in-flight loss)
/// - immediate write error once `broken` is set (or after `fail_after_blackhole` drops)
/// - optional pause gate (`blocked` + `gate`) for backpressure / ordering / queue-full tests
pub struct FaultyDuplexWriter {
    pub inner: WriteHalf<DuplexStream>,
    pub sequenced_written: Arc<AtomicUsize>,
    pub blackhole_after: Option<usize>,
    pub fail_after_blackhole: Option<usize>,
    pub blackholed_count: Arc<AtomicUsize>,
    pub broken: Arc<AtomicBool>,
    pub blocked: Arc<AtomicBool>,
    pub gate: Arc<Notify>,
}

#[async_trait]
impl FrameWriter for FaultyDuplexWriter {
    async fn write_frame(&mut self, frame: &Frame) -> Result<()> {
        if self.broken.load(Ordering::Acquire) {
            return Err(ConnektError::Closed);
        }
        if frame.frame_type != FrameType::HelloAck {
            while self.blocked.load(Ordering::Acquire) {
                self.gate.notified().await;
            }
        }
        if self.broken.load(Ordering::Acquire) {
            return Err(ConnektError::Closed);
        }
        if frame.has_seq() {
            let n = self.sequenced_written.fetch_add(1, Ordering::AcqRel) + 1;
            if let Some(after) = self.blackhole_after {
                if n > after {
                    let bh = self.blackholed_count.fetch_add(1, Ordering::AcqRel) + 1;
                    if let Some(limit) = self.fail_after_blackhole {
                        if bh > limit {
                            self.broken.store(true, Ordering::Release);
                            return Err(ConnektError::Closed);
                        }
                    }
                    return Ok(());
                }
            }
        }
        write_frame(&mut self.inner, frame).await
    }

    async fn close(&mut self) -> Result<()> {
        self.broken.store(true, Ordering::Release);
        self.blocked.store(false, Ordering::Release);
        self.gate.notify_waiters();
        Ok(())
    }
}

pub struct PipeHandle {
    pub stream: DuplexStream,
    pub disconnect: CancellationToken,
    pub blackholed: Arc<AtomicUsize>,
    pub broken: Arc<AtomicBool>,
    pub blocked: Arc<AtomicBool>,
    pub gate: Arc<Notify>,
    pub ack: HelloAckHeader,
    pub ack_json: serde_json::Value,
}

impl PipeHandle {
    pub fn pause_writes(&self) {
        self.blocked.store(true, Ordering::Release);
    }

    pub fn resume_writes(&self) {
        self.blocked.store(false, Ordering::Release);
        self.gate.notify_waiters();
    }
}

pub struct ConnectOpts<'a> {
    /// Extra or deliberately malformed fields for handshake negotiation tests.
    pub hello_fields: Option<serde_json::Value>,
    pub peer_id: &'a str,
    pub session_id: &'a str,
    pub transport: TransportKind,
    pub reliable: bool,
    pub unverified_usb: bool,
    pub last_rx_seq: u64,
    pub blackhole_after: Option<usize>,
    pub fail_after_blackhole: Option<usize>,
    pub start_blocked: bool,
    pub duplex_buf: usize,
}

impl<'a> ConnectOpts<'a> {
    pub fn reliable(peer_id: &'a str, session_id: &'a str, transport: TransportKind) -> Self {
        Self {
            hello_fields: None,
            unverified_usb: false,
            peer_id,
            session_id,
            transport,
            reliable: true,
            last_rx_seq: 0,
            blackhole_after: None,
            fail_after_blackhole: None,
            start_blocked: false,
            duplex_buf: 512 * 1024,
        }
    }

    pub fn legacy(peer_id: &'a str, transport: TransportKind) -> Self {
        Self {
            hello_fields: None,
            unverified_usb: false,
            peer_id,
            session_id: "",
            transport,
            reliable: false,
            last_rx_seq: 0,
            blackhole_after: None,
            fail_after_blackhole: None,
            start_blocked: false,
            duplex_buf: 512 * 1024,
        }
    }
}

pub async fn start_handshake_with_opts(
    hub: &ConnektHub,
    opts: ConnectOpts<'_>,
) -> (
    DuplexStream,
    CancellationToken,
    Arc<AtomicUsize>,
    Arc<AtomicBool>,
    Arc<AtomicBool>,
    Arc<Notify>,
) {
    let (mut client_side, hub_side) = duplex(opts.duplex_buf);
    let (r, w) = tokio::io::split(hub_side);
    let disconnect = CancellationToken::new();
    let broken = Arc::new(AtomicBool::new(false));
    let blackholed = Arc::new(AtomicUsize::new(0));
    let blocked = Arc::new(AtomicBool::new(opts.start_blocked));
    let gate = Arc::new(Notify::new());

    let conn = InboundConnection {
        meta: ConnectionMeta {
            adb_pairing: !opts.unverified_usb && opts.transport == TransportKind::Adb,
            wired_usb: opts.transport.is_usb() && !opts.unverified_usb,
            transport: opts.transport.clone(),
            serial: if opts.transport == TransportKind::Adb {
                Some("SER-USB-01".into())
            } else {
                None
            },
            remote_addr: None,
        },
        reader: Box::new(DuplexReader(r)),
        writer: Box::new(FaultyDuplexWriter {
            inner: w,
            sequenced_written: Arc::new(AtomicUsize::new(0)),
            blackhole_after: opts.blackhole_after,
            fail_after_blackhole: opts.fail_after_blackhole,
            blackholed_count: blackholed.clone(),
            broken: broken.clone(),
            blocked: blocked.clone(),
            gate: gate.clone(),
        }),
        disconnect: disconnect.clone(),
    };
    hub.accept_connection(conn).await.expect("accept conn");

    let hello = HelloHeader {
        peer_id: opts.peer_id.to_string(),
        device_id: format!("dev-{}", opts.peer_id),
        package_name: format!("com.test.{}", opts.peer_id),
        app_name: format!("App {}", opts.peer_id),
        process_name: format!("com.test.{}", opts.peer_id),
        pid: 4242,
        platform: if opts.reliable { "android" } else { "web" }.into(),
        model: "Pixel 9".into(),
        manufacturer: "Google".into(),
        os_version: "15".into(),
        transport: opts.transport,
        sdk_version: if opts.reliable { "0.2.0" } else { "0.1.0" }.into(),
        session_id: opts.session_id.to_string(),
        caps: if opts.reliable {
            vec![CAP_RELIABLE_FAILOVER.to_string()]
        } else {
            vec![]
        },
        last_rx_seq: opts.last_rx_seq,
        stream_rx_seqs: Default::default(),
    };
    let mut hello = serde_json::to_value(hello).unwrap();
    if let Some(serde_json::Value::Object(fields)) = opts.hello_fields {
        hello.as_object_mut().unwrap().extend(fields);
    }
    let hello_frame =
        Frame::with_json_header(FrameType::Hello, &hello, Bytes::new()).expect("encode hello");
    write_frame(&mut client_side, &hello_frame)
        .await
        .expect("send hello");

    (client_side, disconnect, blackholed, broken, blocked, gate)
}

pub async fn connect_pipe(hub: &ConnektHub, opts: ConnectOpts<'_>) -> PipeHandle {
    let reliable = opts.reliable;
    let duplex_buf = opts.duplex_buf;
    let (mut client_side, disconnect, blackholed, broken, blocked, gate) =
        start_handshake_with_opts(hub, opts).await;
    let max_read = DEFAULT_MAX_PAYLOAD_LEN.max(duplex_buf);
    let ack_frame = read_frame(&mut client_side, max_read)
        .await
        .expect("read ack")
        .expect("HELLO_ACK frame");
    assert_eq!(ack_frame.frame_type, FrameType::HelloAck);
    let ack: HelloAckHeader = ack_frame.parse_header().expect("parse HELLO_ACK");
    if reliable {
        assert!(
            ack.caps.iter().any(|c| c == CAP_RELIABLE_FAILOVER),
            "Hub must advertise reliable_failover capability"
        );
    } else {
        assert!(
            ack.caps.is_empty(),
            "Legacy peer must not receive reliable_failover cap"
        );
    }

    PipeHandle {
        stream: client_side,
        disconnect,
        blackholed,
        broken,
        blocked,
        gate,
        ack,
        ack_json: ack_frame.parse_header().unwrap(),
    }
}

pub async fn next_business_timeout(pipe: &mut PipeHandle, wait: Duration) -> Option<Frame> {
    tokio::time::timeout(wait, async {
        loop {
            let f = read_frame(&mut pipe.stream, DEFAULT_MAX_PAYLOAD_LEN)
                .await
                .ok()??;
            if f.is_reliable_business_frame() {
                return Some(f);
            }
        }
    })
    .await
    .ok()
    .flatten()
}

pub async fn next_business(pipe: &mut PipeHandle) -> Option<Frame> {
    next_business_timeout(pipe, Duration::from_millis(500)).await
}

pub async fn next_non_peerlist_timeout(pipe: &mut PipeHandle, wait: Duration) -> Option<Frame> {
    tokio::time::timeout(wait, async {
        loop {
            let f = read_frame(&mut pipe.stream, DEFAULT_MAX_PAYLOAD_LEN)
                .await
                .ok()??;
            if f.frame_type != FrameType::PeerList {
                return Some(f);
            }
        }
    })
    .await
    .ok()
    .flatten()
}

pub async fn wait_suspended(hub: &ConnektHub, peer_id: &str) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let peers = hub.list_peers().await;
            if peers
                .iter()
                .any(|p| p.peer_id == peer_id && p.transports.is_empty())
            {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("timed out waiting for peer to enter suspended state");
}

pub fn route_header(src: &str, dst: &str, ch: &str) -> RouteHeader {
    RouteHeader {
        src: src.to_string(),
        dst: dst.to_string(),
        dsts: Vec::new(),
        ch: ch.to_string(),
        meta: StreamMeta::new(),
        err_code: None,
        err_msg: None,
    }
}
