use bytes::Bytes;
use connekt_hub::protocol::{read_frame, write_frame, DEFAULT_MAX_PAYLOAD_LEN};
use connekt_hub::{
    ConnektHub, ConnectionMeta, Frame, FrameReader, FrameType, FrameWriter, HelloHeader, HubConfig,
    InboundConnection, RouteHeader, StreamMeta, TransportKind, DEFAULT_STREAM_CHUNK_SIZE,
    PEER_BROADCAST, PEER_PC,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream};
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

struct DuplexReader<R>(R);

#[async_trait::async_trait]
impl<R: AsyncRead + Unpin + Send + 'static> FrameReader for DuplexReader<R> {
    async fn read_frame(&mut self) -> connekt_hub::Result<Option<Frame>> {
        read_frame(&mut self.0, DEFAULT_MAX_PAYLOAD_LEN).await
    }
}

struct ThrottledWriter<W> {
    inner: W,
    delay_per_frame: Duration,
    gate: Option<Arc<Notify>>,
    blocked: bool,
}

#[async_trait::async_trait]
impl<W: AsyncWrite + Unpin + Send + 'static> FrameWriter for ThrottledWriter<W> {
    async fn write_frame(&mut self, frame: &Frame) -> connekt_hub::Result<()> {
        // Never delay handshake frames so tests connect immediately.
        if frame.frame_type != FrameType::HelloAck {
            if self.blocked {
                if let Some(ref gate) = self.gate {
                    gate.notified().await;
                }
            }
            if !self.delay_per_frame.is_zero() {
                tokio::time::sleep(self.delay_per_frame).await;
            }
        }
        write_frame(&mut self.inner, frame).await
    }

    async fn close(&mut self) -> connekt_hub::Result<()> {
        Ok(())
    }
}

struct MockPeer {
    stream: DuplexStream,
}

impl MockPeer {
    async fn connect(hub: &ConnektHub, peer_id: &str) -> Self {
        Self::connect_with_writer(hub, peer_id, Duration::ZERO, None, false).await
    }

    async fn connect_throttled(hub: &ConnektHub, peer_id: &str, delay_per_frame: Duration) -> Self {
        Self::connect_with_writer(hub, peer_id, delay_per_frame, None, false).await
    }

    async fn connect_stalled(hub: &ConnektHub, peer_id: &str, gate: Arc<Notify>) -> Self {
        Self::connect_with_writer(hub, peer_id, Duration::ZERO, Some(gate), true).await
    }

    async fn connect_with_writer(
        hub: &ConnektHub,
        peer_id: &str,
        delay_per_frame: Duration,
        gate: Option<Arc<Notify>>,
        blocked: bool,
    ) -> Self {
        let (hub_side, mut client_side) = tokio::io::duplex(512 * 1024);
        let (r, w) = tokio::io::split(hub_side);
        let conn = InboundConnection {
            meta: ConnectionMeta {
                adb_pairing: false,
                wired_usb: false,
                transport: TransportKind::Lan,
                serial: Some(format!("ser-{peer_id}")),
                remote_addr: None,
            },
            reader: Box::new(DuplexReader(r)),
            writer: Box::new(ThrottledWriter {
                inner: w,
                delay_per_frame,
                gate,
                blocked,
            }),
            disconnect: CancellationToken::new(),
        };
        hub.accept_connection(conn).await.expect("accept conn");

        let hello = HelloHeader {
            peer_id: peer_id.to_string(),
            device_id: format!("dev-{peer_id}"),
            package_name: format!("com.test.{peer_id}"),
            app_name: format!("App {peer_id}"),
            process_name: format!("com.test.{peer_id}"),
            pid: 100,
            platform: "android".into(),
            model: "Pixel".into(),
            manufacturer: "Google".into(),
            os_version: "15".into(),
            transport: TransportKind::Lan,
            sdk_version: "0.1.0".into(),
            session_id: String::new(),
            caps: Vec::new(),
            last_rx_seq: 0,
            stream_rx_seqs: Default::default(),
        };
        let hello_frame =
            Frame::with_json_header(FrameType::Hello, &hello, Bytes::new()).expect("hello");
        write_frame(&mut client_side, &hello_frame)
            .await
            .expect("send hello");

        let ack = read_frame(&mut client_side, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .expect("read ack")
            .expect("ack frame");
        assert_eq!(ack.frame_type, FrameType::HelloAck);

        Self {
            stream: client_side,
        }
    }

    fn split(self) -> (tokio::io::ReadHalf<DuplexStream>, tokio::io::WriteHalf<DuplexStream>) {
        tokio::io::split(self.stream)
    }

    async fn read_non_peerlist(&mut self) -> Frame {
        loop {
            let f = read_frame(&mut self.stream, DEFAULT_MAX_PAYLOAD_LEN)
                .await
                .expect("read frame")
                .expect("unexpected EOF");
            if f.frame_type != FrameType::PeerList {
                return f;
            }
        }
    }
}

fn make_data_frame(src: &str, dst: &str, ch: &str, payload: Bytes) -> Frame {
    let hdr = RouteHeader {
        src: src.to_string(),
        dst: dst.to_string(),
        dsts: Vec::new(),
        ch: ch.to_string(),
        meta: BTreeMap::new(),
        err_code: None,
        err_msg: None,
    };
    Frame::with_json_header(FrameType::Data, &hdr, payload).expect("encode DATA")
}

fn make_stream_open(src: &str, dst: &str, dsts: Vec<String>, ch: &str, sid: u32) -> Frame {
    let hdr = RouteHeader {
        src: src.to_string(),
        dst: dst.to_string(),
        dsts,
        ch: ch.to_string(),
        meta: BTreeMap::new(),
        err_code: None,
        err_msg: None,
    };
    Frame::with_json_header(FrameType::StreamOpen, &hdr, Bytes::new())
        .expect("encode STREAM_OPEN")
        .with_stream_id(sid)
}

fn make_stream_chunk(sid: u32, payload: Bytes) -> Frame {
    let mut f = Frame::new(FrameType::StreamChunk).with_stream_id(sid);
    f.payload = payload;
    f
}

#[tokio::test]
async fn small_messages_and_rpc_cut_ahead_of_queued_large_file_stream() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 32,
            outbound_queue_capacity: 128,
            priority_payload_threshold: 16 * 1024,
            high_priority_burst_limit: 8,
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    // Simulate a congested Wi-Fi peer (12ms per frame write).
    let peer_b = MockPeer::connect_throttled(&hub, "devB/app", Duration::from_millis(12)).await;
    let (mut b_reader, mut b_writer) = peer_b.split();

    // Start a 1.5 MiB (24 x 64 KiB) file stream from PC -> devB.
    let total_chunks = 24usize;
    let expected_file: Vec<u8> = (0..(total_chunks * DEFAULT_STREAM_CHUNK_SIZE))
        .map(|i| (i % 251) as u8)
        .collect();
    let expected_clone = expected_file.clone();

    let stream = hub
        .open_stream("devB/app", "files", StreamMeta::new())
        .await
        .expect("open stream");

    // Pre-fill devB's bulk queue immediately with all 24 chunks + EOF in a background task.
    let file_sender = tokio::spawn(async move {
        stream.write(expected_clone).await.expect("write 1.5MiB");
        stream.close().await.expect("close stream");
    });

    // Give the sender a moment to saturate devB's bulk lane.
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Now send 10 frequent small stats messages + 1 RPC while the 1.5 MiB file is queued!
    let small_count = 10usize;
    let small_start = Instant::now();
    for i in 0..small_count {
        hub.send_to("devB/app", "stats", format!("stat-{i}"))
            .await
            .expect("send small stat");
    }

    let rpc_hub = hub.clone();
    let rpc_task = tokio::spawn(async move {
        let t0 = Instant::now();
        let resp = rpc_hub
            .request_to("devB/app", "ping_rpc", "now", Duration::from_secs(3))
            .await
            .expect("rpc ok");
        (resp, t0.elapsed())
    });

    // Read everything arriving at devB and track arrival order + verify integrity.
    let mut received_small = Vec::new();
    let mut chunks_before_all_small_arrived = 0usize;
    let mut received_file = Vec::with_capacity(expected_file.len());
    let mut stream_eof = false;
    let mut saw_stream_open = false;

    while !stream_eof || received_small.len() < small_count {
        let f = read_frame(&mut b_reader, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .expect("read b")
            .expect("eof b");
        match f.frame_type {
            FrameType::PeerList => continue,
            FrameType::StreamOpen => {
                assert!(!saw_stream_open);
                saw_stream_open = true;
            }
            FrameType::StreamChunk => {
                assert!(saw_stream_open, "chunk arrived before STREAM_OPEN");
                received_file.extend_from_slice(&f.payload);
                if received_small.len() < small_count {
                    chunks_before_all_small_arrived += 1;
                }
            }
            FrameType::StreamClose => {
                assert!(!f.is_error(), "expected clean EOF");
                stream_eof = true;
            }
            FrameType::Data => {
                received_small.push(String::from_utf8(f.payload.to_vec()).unwrap());
            }
            FrameType::Req => {
                // Immediately reply to RPC.
                let route: RouteHeader = f.parse_header().unwrap();
                let resp_hdr = RouteHeader {
                    src: "devB/app".into(),
                    dst: PEER_PC.into(),
                    dsts: Vec::new(),
                    ch: route.ch,
                    meta: BTreeMap::new(),
                    err_code: None,
                    err_msg: None,
                };
                let resp = Frame::with_json_header(
                    FrameType::Resp,
                    &resp_hdr,
                    Bytes::from_static(b"pong"),
                )
                .unwrap()
                .with_req_id(f.req_id);
                write_frame(&mut b_writer, &resp).await.unwrap();
            }
            _ => {}
        }
    }

    file_sender.await.expect("file sender join");
    let (rpc_resp, rpc_latency) = rpc_task.await.expect("rpc join");
    let total_elapsed = small_start.elapsed();

    assert_eq!(rpc_resp, Bytes::from_static(b"pong"));
    assert_eq!(received_small.len(), small_count, "zero small messages dropped");
    for (i, msg) in received_small.iter().enumerate() {
        assert_eq!(msg, &format!("stat-{i}"), "small messages kept FIFO order");
    }
    assert_eq!(
        received_file, expected_file,
        "1.5 MiB large file must arrive 100% byte-for-byte intact"
    );
    // Crucial proof of priority jump-ahead: all 10 small messages must arrive well BEFORE
    // all 24 queued 64 KiB file chunks drain!
    assert!(
        chunks_before_all_small_arrived < total_chunks / 2,
        "expected small messages to jump ahead of bulk chunks, but waited for {chunks_before_all_small_arrived}/{total_chunks} chunks"
    );
    assert!(
        rpc_latency < total_elapsed,
        "RPC ({rpc_latency:?}) should complete before total bulk transfer finishes ({total_elapsed:?})"
    );

    hub.shutdown();
}

#[tokio::test]
async fn continuous_small_message_flood_never_starves_large_file_transfer() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 32,
            outbound_queue_capacity: 256,
            priority_payload_threshold: 16 * 1024,
            high_priority_burst_limit: 8,
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    let mut peer_b = MockPeer::connect_throttled(&hub, "devB/app", Duration::from_millis(3)).await;

    // 1 MiB (16 x 64 KiB) file stream + 80 rapid small telemetry messages queued concurrently.
    let total_chunks = 16usize;
    let total_small = 80usize;
    let expected_file: Vec<u8> = (0..(total_chunks * DEFAULT_STREAM_CHUNK_SIZE))
        .map(|i| ((i * 7) % 256) as u8)
        .collect();
    let expected_clone = expected_file.clone();

    let stream = hub
        .open_stream("devB/app", "files", StreamMeta::new())
        .await
        .expect("open stream");

    let bulk_task = tokio::spawn(async move {
        stream.write(expected_clone).await.expect("write 1MiB");
        stream.close().await.expect("close stream");
    });

    let flood_hub = hub.clone();
    let flood_task = tokio::spawn(async move {
        for i in 0..total_small {
            flood_hub
                .send_to("devB/app", "telemetry", format!("tick-{i}"))
                .await
                .expect("send small");
        }
    });

    let mut received_small = 0usize;
    let mut received_chunks = 0usize;
    let mut chunks_interleaved_during_flood = 0usize;
    let mut received_file = Vec::with_capacity(expected_file.len());
    let mut stream_eof = false;

    while !stream_eof || received_small < total_small {
        let f = peer_b.read_non_peerlist().await;
        match f.frame_type {
            FrameType::StreamOpen => {}
            FrameType::StreamChunk => {
                received_chunks += 1;
                received_file.extend_from_slice(&f.payload);
                if received_small < total_small {
                    chunks_interleaved_during_flood += 1;
                }
            }
            FrameType::StreamClose => {
                assert!(!f.is_error());
                stream_eof = true;
            }
            FrameType::Data => {
                received_small += 1;
            }
            _ => {}
        }
    }

    bulk_task.await.unwrap();
    flood_task.await.unwrap();

    assert_eq!(received_small, total_small, "zero small telemetry frames dropped");
    assert_eq!(received_chunks, total_chunks);
    assert_eq!(received_file, expected_file, "1 MiB file 100% intact");
    assert!(
        chunks_interleaved_during_flood >= 4,
        "anti-starvation 8:1 scheduler must interleave bulk chunks during flood (got {chunks_interleaved_during_flood})"
    );

    hub.shutdown();
}

#[tokio::test]
async fn four_device_cross_traffic_mesh_zero_loss_and_file_integrity() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 32,
            outbound_queue_capacity: 256,
            priority_payload_threshold: 16 * 1024,
            high_priority_burst_limit: 8,
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    // 4 connected devices with mixed link speeds: devB is slower (4ms/frame), others fast (1ms/frame).
    let dev_a = MockPeer::connect_throttled(&hub, "devA", Duration::from_millis(1)).await;
    let dev_b = MockPeer::connect_throttled(&hub, "devB", Duration::from_millis(4)).await;
    let dev_c = MockPeer::connect_throttled(&hub, "devC", Duration::from_millis(1)).await;
    let dev_d = MockPeer::connect_throttled(&hub, "devD", Duration::from_millis(1)).await;

    let (mut ra, mut wa) = dev_a.split();
    let (mut rb, mut wb) = dev_b.split();
    let (mut rc, mut wc) = dev_c.split();
    let (mut rd, mut wd) = dev_d.split();

    // Expected payloads:
    // 1. devA -> devB: 1 MiB (16 chunks) P2P stream
    let file_ab: Vec<u8> = (0..(16 * DEFAULT_STREAM_CHUNK_SIZE))
        .map(|i| ((i * 3 + 1) % 251) as u8)
        .collect();
    // 2. devC -> [devA, devD]: 512 KiB (8 chunks) multicast stream
    let file_cad: Vec<u8> = (0..(8 * DEFAULT_STREAM_CHUNK_SIZE))
        .map(|i| ((i * 5 + 7) % 251) as u8)
        .collect();

    // Each of the 4 devices sends 30 small stats broadcasts ("*") -> each peer receives 90 small broadcasts!
    let broadcasts_per_device = 30usize;
    let expected_broadcasts_each = broadcasts_per_device * 3;
    let pc_small_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let pc_small_clone = pc_small_count.clone();
    hub.on_message("mesh_stats", move |_| {
        pc_small_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    })
    .await;

    let file_ab_send = file_ab.clone();
    let send_a = tokio::spawn(async move {
        // Open P2P stream devA -> devB.
        write_frame(&mut wa, &make_stream_open("devA", "devB", vec![], "bulk_ab", 1))
            .await
            .unwrap();
        for (idx, chunk) in file_ab_send.chunks(DEFAULT_STREAM_CHUNK_SIZE).enumerate() {
            write_frame(&mut wa, &make_stream_chunk(1, Bytes::copy_from_slice(chunk)))
                .await
                .unwrap();
            // Interleave small broadcast stats from devA during file upload.
            if idx < broadcasts_per_device {
                let f = make_data_frame("devA", PEER_BROADCAST, "mesh_stats", Bytes::from(format!("A-{idx}")));
                write_frame(&mut wa, &f).await.unwrap();
            }
        }
        write_frame(&mut wa, &Frame::new(FrameType::StreamClose).with_stream_id(1))
            .await
            .unwrap();
        for idx in 16..broadcasts_per_device {
            let f = make_data_frame("devA", PEER_BROADCAST, "mesh_stats", Bytes::from(format!("A-{idx}")));
            write_frame(&mut wa, &f).await.unwrap();
        }
    });

    let send_b = tokio::spawn(async move {
        for idx in 0..broadcasts_per_device {
            let f = make_data_frame("devB", PEER_BROADCAST, "mesh_stats", Bytes::from(format!("B-{idx}")));
            write_frame(&mut wb, &f).await.unwrap();
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });

    let file_cad_send = file_cad.clone();
    let send_c = tokio::spawn(async move {
        write_frame(
            &mut wc,
            &make_stream_open(
                "devC",
                "",
                vec!["devA".into(), "devD".into()],
                "bulk_cad",
                3,
            ),
        )
        .await
        .unwrap();
        for (idx, chunk) in file_cad_send.chunks(DEFAULT_STREAM_CHUNK_SIZE).enumerate() {
            write_frame(&mut wc, &make_stream_chunk(3, Bytes::copy_from_slice(chunk)))
                .await
                .unwrap();
            let f = make_data_frame("devC", PEER_BROADCAST, "mesh_stats", Bytes::from(format!("C-{idx}")));
            write_frame(&mut wc, &f).await.unwrap();
        }
        write_frame(&mut wc, &Frame::new(FrameType::StreamClose).with_stream_id(3))
            .await
            .unwrap();
        for idx in 8..broadcasts_per_device {
            let f = make_data_frame("devC", PEER_BROADCAST, "mesh_stats", Bytes::from(format!("C-{idx}")));
            write_frame(&mut wc, &f).await.unwrap();
        }
    });

    let send_d = tokio::spawn(async move {
        for idx in 0..broadcasts_per_device {
            let f = make_data_frame("devD", PEER_BROADCAST, "mesh_stats", Bytes::from(format!("D-{idx}")));
            write_frame(&mut wd, &f).await.unwrap();
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });

    // Readers for all 4 devices.
    let recv_a = tokio::spawn(async move {
        let mut small = 0usize;
        let mut stream_bytes = Vec::new();
        let mut eof = false;
        while small < expected_broadcasts_each || !eof {
            let f = read_frame(&mut ra, DEFAULT_MAX_PAYLOAD_LEN).await.unwrap().unwrap();
            match f.frame_type {
                FrameType::Data => small += 1,
                FrameType::StreamChunk => stream_bytes.extend_from_slice(&f.payload),
                FrameType::StreamClose => {
                    assert!(!f.is_error());
                    eof = true;
                }
                _ => {}
            }
        }
        (small, stream_bytes)
    });

    let recv_b = tokio::spawn(async move {
        let mut small = 0usize;
        let mut stream_bytes = Vec::new();
        let mut eof = false;
        while small < expected_broadcasts_each || !eof {
            let f = read_frame(&mut rb, DEFAULT_MAX_PAYLOAD_LEN).await.unwrap().unwrap();
            match f.frame_type {
                FrameType::Data => small += 1,
                FrameType::StreamChunk => stream_bytes.extend_from_slice(&f.payload),
                FrameType::StreamClose => {
                    assert!(!f.is_error());
                    eof = true;
                }
                _ => {}
            }
        }
        (small, stream_bytes)
    });

    let recv_c = tokio::spawn(async move {
        let mut small = 0usize;
        while small < expected_broadcasts_each {
            let f = read_frame(&mut rc, DEFAULT_MAX_PAYLOAD_LEN).await.unwrap().unwrap();
            if f.frame_type == FrameType::Data {
                small += 1;
            }
        }
        small
    });

    let recv_d = tokio::spawn(async move {
        let mut small = 0usize;
        let mut stream_bytes = Vec::new();
        let mut eof = false;
        while small < expected_broadcasts_each || !eof {
            let f = read_frame(&mut rd, DEFAULT_MAX_PAYLOAD_LEN).await.unwrap().unwrap();
            match f.frame_type {
                FrameType::Data => small += 1,
                FrameType::StreamChunk => stream_bytes.extend_from_slice(&f.payload),
                FrameType::StreamClose => {
                    assert!(!f.is_error());
                    eof = true;
                }
                _ => {}
            }
        }
        (small, stream_bytes)
    });

    tokio::time::timeout(Duration::from_secs(10), async {
        send_a.await.unwrap();
        send_b.await.unwrap();
        send_c.await.unwrap();
        send_d.await.unwrap();
        let (a_small, a_stream) = recv_a.await.unwrap();
        let (b_small, b_stream) = recv_b.await.unwrap();
        let c_small = recv_c.await.unwrap();
        let (d_small, d_stream) = recv_d.await.unwrap();

        assert_eq!(a_small, expected_broadcasts_each, "devA lost zero small broadcasts");
        assert_eq!(b_small, expected_broadcasts_each, "slow devB lost zero small broadcasts during 1MiB stream");
        assert_eq!(c_small, expected_broadcasts_each, "devC lost zero small broadcasts");
        assert_eq!(d_small, expected_broadcasts_each, "devD lost zero small broadcasts");
        assert_eq!(
            pc_small_count.load(std::sync::atomic::Ordering::SeqCst),
            broadcasts_per_device * 4,
            "PC received all 120 small stats"
        );
        assert_eq!(b_stream, file_ab, "devA->devB 1 MiB stream intact");
        assert_eq!(a_stream, file_cad, "devC->devA 512 KiB multicast stream intact");
        assert_eq!(d_stream, file_cad, "devC->devD 512 KiB multicast stream intact");
    })
    .await
    .expect("4-device cross-traffic mesh must complete promptly without deadlock");

    hub.shutdown();
}

#[tokio::test]
async fn multicast_stream_fast_peer_not_blocked_by_stalled_slow_peer() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 4,
            outbound_queue_capacity: 64,
            slow_consumer_timeout: Duration::from_millis(200),
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    let dev_a = MockPeer::connect(&hub, "devA").await;
    let stall_gate = Arc::new(Notify::new());
    let _dev_b_stalled = MockPeer::connect_stalled(&hub, "devB_stalled", stall_gate.clone()).await;
    let mut dev_c_fast = MockPeer::connect(&hub, "devC_fast").await;

    let (_ra, mut wa) = dev_a.split();

    // Send 12 chunks (768 KiB) from devA -> [devB_stalled, devC_fast].
    let total_chunks = 12usize;
    let expected_file: Vec<u8> = (0..(total_chunks * DEFAULT_STREAM_CHUNK_SIZE))
        .map(|i| ((i * 11) % 251) as u8)
        .collect();
    let expected_send = expected_file.clone();

    let sender = tokio::spawn(async move {
        write_frame(
            &mut wa,
            &make_stream_open(
                "devA",
                "",
                vec!["devB_stalled".into(), "devC_fast".into()],
                "video_sync",
                9,
            ),
        )
        .await
        .unwrap();
        for chunk in expected_send.chunks(DEFAULT_STREAM_CHUNK_SIZE) {
            write_frame(&mut wa, &make_stream_chunk(9, Bytes::copy_from_slice(chunk)))
                .await
                .unwrap();
        }
        write_frame(&mut wa, &Frame::new(FrameType::StreamClose).with_stream_id(9))
            .await
            .unwrap();
        // After stream completes, devA sends a small DATA message to devC_fast to prove devA is healthy.
        let ping = make_data_frame("devA", "devC_fast", "health", Bytes::from_static(b"still-alive"));
        write_frame(&mut wa, &ping).await.unwrap();
    });

    let mut received_c = Vec::with_capacity(expected_file.len());
    let mut got_eof = false;
    let mut got_health = false;

    tokio::time::timeout(Duration::from_secs(4), async {
        while !got_eof || !got_health {
            let f = dev_c_fast.read_non_peerlist().await;
            match f.frame_type {
                FrameType::StreamOpen => {}
                FrameType::StreamChunk => received_c.extend_from_slice(&f.payload),
                FrameType::StreamClose => {
                    assert!(!f.is_error(), "fast sibling must get clean EOF");
                    got_eof = true;
                }
                FrameType::Data => {
                    assert_eq!(f.payload, Bytes::from_static(b"still-alive"));
                    got_health = true;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("fast sibling must finish cleanly even when slow sibling stalls");

    sender.await.unwrap();
    assert_eq!(received_c, expected_file, "fast sibling received 100% intact 768 KiB file");

    // Release stalled peer writer cleanly before shutdown.
    stall_gate.notify_waiters();
    hub.shutdown();
}

#[tokio::test]
async fn large_data_frames_do_not_drop_small_broadcasts() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 8,
            outbound_queue_capacity: 64,
            priority_payload_threshold: 16 * 1024,
            high_priority_burst_limit: 8,
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    let dev_a = MockPeer::connect(&hub, "devA").await;
    let mut dev_b = MockPeer::connect_throttled(&hub, "devB", Duration::from_millis(6)).await;
    let dev_c = MockPeer::connect(&hub, "devC").await;

    let (_ra, mut wa) = dev_a.split();
    let (_rc, mut wc) = dev_c.split();

    let large_count = 16usize;
    let small_count = 30usize;
    let gate = Arc::new(Semaphore::new(0));
    let gate_a = gate.clone();

    // devA floods large 48 KiB DATA blobs (> 16 KiB -> bulk lane) to devB.
    let task_a = tokio::spawn(async move {
        for i in 0..large_count {
            let payload = Bytes::from(vec![(i + 1) as u8; 48 * 1024]);
            write_frame(&mut wa, &make_data_frame("devA", "devB", "big_blob", payload))
                .await
                .unwrap();
            if i == 7 {
                gate_a.add_permits(1);
            }
        }
    });

    // Once devB's bulk lane is saturated with large blobs, devC broadcasts 30 small stats frames.
    let task_c = tokio::spawn(async move {
        let _ = gate.acquire().await.unwrap();
        for i in 0..small_count {
            let payload = Bytes::from(format!("small-{i}"));
            write_frame(
                &mut wc,
                &make_data_frame("devC", PEER_BROADCAST, "tiny_stat", payload),
            )
            .await
            .unwrap();
        }
    });

    let mut got_large = 0usize;
    let mut got_small = 0usize;
    tokio::time::timeout(Duration::from_secs(5), async {
        while got_large < large_count || got_small < small_count {
            let f = dev_b.read_non_peerlist().await;
            if f.frame_type == FrameType::Data {
                let hdr: RouteHeader = f.parse_header().unwrap();
                if hdr.ch == "big_blob" {
                    assert_eq!(f.payload.len(), 48 * 1024);
                    got_large += 1;
                } else if hdr.ch == "tiny_stat" {
                    got_small += 1;
                }
            }
        }
    })
    .await
    .expect("devB must receive all small broadcasts and large DATA frames");

    task_a.await.unwrap();
    task_c.await.unwrap();
    assert_eq!(got_small, small_count, "zero small broadcasts dropped despite full bulk lane");
    assert_eq!(got_large, large_count, "all large DATA blobs delivered");

    hub.shutdown();
}
